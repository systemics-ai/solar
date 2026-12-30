use std::path::PathBuf;
#[cfg(unix)]
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use solar_cdp::{CdpClient, KeyEventType, MouseButtonKind, MouseEventType};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const SERVER_NAME: &str = "solar-mcp";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RuntimeDiscovery {
    cdp_ws_url: Option<String>,
    cdp_http_url: Option<String>,
    control_http_url: Option<String>,
    #[serde(default)]
    control_token: Option<String>,
    debug_port: Option<u16>,
    host_pid: Option<u32>,
    app_pid: Option<u32>,
    browser_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PageTab {
    id: String,
    title: String,
    url: String,
    #[serde(rename = "type")]
    target_type: String,
}

#[derive(Clone)]
struct SolarBridge {
    cdp_ws_url: String,
    cdp_http_url: String,
    control_http_url: Option<String>,
    control_token: Option<String>,
    client: CdpClient,
    active_target_id: Option<String>,
    active_session_id: Option<String>,
}

impl SolarBridge {
    async fn discover_endpoints() -> Result<(String, String, Option<String>, Option<String>)> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()?;

        // 1. Explicit SOLAR_CDP_URL env var (also keep control_http_url & token from env or runtime.json)
        if let Ok(ws) = std::env::var("SOLAR_CDP_URL")
            && !ws.trim().is_empty()
        {
            let http_url = ws_to_http_base(&ws).unwrap_or_else(|| "http://127.0.0.1:9222".into());
            let env_ctrl = std::env::var("SOLAR_CONTROL_URL").ok();
            let env_tok = std::env::var("SOLAR_CONTROL_TOKEN").ok();
            let disc = load_runtime_discovery();
            let ctrl = resolve_control_url_from_discovery(
                &http_url,
                env_ctrl.as_deref(),
                disc.as_ref(),
            );
            let tok = resolve_control_token_from_discovery(
                &http_url,
                env_tok.as_deref(),
                disc.as_ref(),
            );
            return Ok((ws.trim().to_owned(), http_url, ctrl, tok));
        }

        // 2. Solar runtime.json discovery file
        let runtime_path = dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Solar")
            .join("runtime.json");
        if let Ok(raw) = std::fs::read_to_string(&runtime_path)
            && let Ok(disc) = serde_json::from_str::<RuntimeDiscovery>(&raw)
            && let Some(http_url) = disc.cdp_http_url
            && let Ok(ver) = http.get(format!("{http_url}/json/version")).send().await
            && ver.status().is_success()
            && let Ok(v) = ver.json::<Value>().await
            && let Some(ws) = v.get("webSocketDebuggerUrl").and_then(Value::as_str)
        {
            return Ok((ws.to_owned(), http_url, disc.control_http_url, disc.control_token));
        }

        // 3. Fallback: inspect running Solar Chromium host process for --remote-debugging-port
        if let Some(port) = detect_solar_debug_port_from_ps() {
            let http_url = format!("http://127.0.0.1:{port}");
            if let Ok(ver) = http.get(format!("{http_url}/json/version")).send().await
                && ver.status().is_success()
                && let Ok(v) = ver.json::<Value>().await
                && let Some(ws) = v.get("webSocketDebuggerUrl").and_then(Value::as_str)
            {
                return Ok((ws.to_owned(), http_url, None, None));
            }
        }

        Err(anyhow!(
            "Solar Browser is not running (no live CDP endpoint found in SOLAR_CDP_URL, {}, or active Solar Chrome host). Launch Solar first.",
            if cfg!(target_os = "windows") {
                r"%LOCALAPPDATA%\Solar\runtime.json"
            } else if cfg!(target_os = "macos") {
                "~/Library/Application Support/Solar/runtime.json"
            } else {
                "~/.local/share/Solar/runtime.json"
            }
        ))
    }

    async fn connect() -> Result<Self> {
        let (ws_url, http_url, control_http_url, control_token) = Self::discover_endpoints().await?;
        let client = CdpClient::connect(&ws_url).await?;
        Ok(Self {
            cdp_ws_url: ws_url,
            cdp_http_url: http_url,
            control_http_url,
            control_token,
            client,
            active_target_id: None,
            active_session_id: None,
        })
    }

    async fn open_target_id(&self, url: &str) -> Result<String> {
        if let Some(ctrl) = &self.control_http_url {
            let http = reqwest::Client::builder()
                .timeout(Duration::from_secs(6))
                .build()?;
            let target_url = if url.is_empty() || url == "about:blank" {
                "data:text/html,<!doctype html><html><body></body></html>"
            } else {
                url
            };
            let mut req = http
                .post(format!("{ctrl}/tabs/open"))
                .json(&json!({ "url": target_url }));
            if let Some(tok) = self.control_token.as_deref().filter(|s| !s.is_empty()) {
                req = req.bearer_auth(tok);
            }
            let resp = req.send().await?;
            if !resp.status().is_success() {
                return Err(anyhow!("Solar control API /tabs/open failed: HTTP {}", resp.status()));
            }
            let body: Value = resp.json().await?;
            if let Some(tid) = body.get("target_id").and_then(Value::as_str)
                && !tid.is_empty()
            {
                return Ok(tid.to_owned());
            }
            return Err(anyhow!(
                "Solar control API /tabs/open did not return a target_id: {body}"
            ));
        }
        Ok(self.client.create_target("about:blank").await?)
    }

    async fn list_tabs(&self) -> Result<Vec<PageTab>> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()?;
        let tabs: Vec<PageTab> = http
            .get(format!("{}/json/list", self.cdp_http_url))
            .send()
            .await?
            .json()
            .await?;
        Ok(tabs
            .into_iter()
            .filter(|t| t.target_type == "page" && !t.url.starts_with("devtools://"))
            .collect())
    }

    async fn ensure_session(&mut self, requested_target: Option<&str>) -> Result<(String, String)> {
        if let Some(tid) = requested_target {
            if self.active_target_id.as_deref() == Some(tid)
                && let Some(sid) = self.active_session_id.clone()
            {
                return Ok((tid.to_owned(), sid));
            }
            let sid = self.client.attach_to_target(tid).await?;
            let _ = self.client.page_enable(&sid).await;
            self.active_target_id = Some(tid.to_owned());
            self.active_session_id = Some(sid.clone());
            return Ok((tid.to_owned(), sid));
        }

        let tabs = self.list_tabs().await?;
        if let (Some(cur_tid), Some(cur_sid)) = (&self.active_target_id, &self.active_session_id)
            && tabs.iter().any(|t| &t.id == cur_tid)
        {
            return Ok((cur_tid.clone(), cur_sid.clone()));
        }

        // Prefer Solar's currently active tab URL (via Control API or SOLAR_ACTIVE_URL),
        // else the first non-about:blank page tab, else first page tab, else open a fresh tab.
        let mut active_url: Option<String> = None;
        if let Some(ctrl) = &self.control_http_url
            && let Ok(http) = reqwest::Client::builder()
                .timeout(Duration::from_millis(800))
                .build()
        {
            let mut req = http.get(format!("{ctrl}/tabs"));
            if let Some(tok) = self.control_token.as_deref().filter(|s| !s.is_empty()) {
                req = req.bearer_auth(tok);
            }
            if let Ok(resp) = req.send().await
                && resp.status().is_success()
                && let Ok(val) = resp.json::<Value>().await
                && let Some(aid) = val.get("active_tab").and_then(Value::as_str)
                && let Some(arr) = val.get("tabs").and_then(Value::as_array)
            {
                active_url = arr
                    .iter()
                    .find(|t| t.get("id").and_then(Value::as_str) == Some(aid))
                    .and_then(|t| t.get("url").and_then(Value::as_str))
                    .map(str::to_owned);
            }
        }
        if active_url.is_none() {
            active_url = std::env::var("SOLAR_ACTIVE_URL")
                .ok()
                .filter(|s| !s.trim().is_empty());
        }
        let chosen_id = if let Some(ref aurl) = active_url
            && aurl != "solar://newtab"
            && let Some(tab) = tabs.iter().find(|t| {
                t.url == *aurl || t.url.trim_end_matches('/') == aurl.trim_end_matches('/')
            })
        {
            tab.id.clone()
        } else if let Some(tab) = tabs
            .iter()
            .find(|t| !t.url.is_empty() && t.url != "about:blank")
            .or_else(|| tabs.first())
        {
            tab.id.clone()
        } else {
            self.open_target_id("about:blank").await?
        };

        let sid = self.client.attach_to_target(&chosen_id).await?;
        let _ = self.client.page_enable(&sid).await;
        self.active_target_id = Some(chosen_id.clone());
        self.active_session_id = Some(sid.clone());
        Ok((chosen_id, sid))
    }

    async fn wait_document_ready(&self, sid: &str, timeout_ms: u64) {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        while Instant::now() < deadline {
            if let Ok(v) = self
                .client
                .runtime_evaluate(sid, "document.readyState")
                .await
                && matches!(v.as_str(), Some("interactive" | "complete"))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    }

    async fn open_tab(&mut self, url: &str) -> Result<Value> {
        let started = Instant::now();
        let using_control_api = self.control_http_url.is_some();
        let tid = self.open_target_id(url).await?;
        let sid = self.client.attach_to_target(&tid).await?;
        let _ = self.client.page_enable(&sid).await;
        if !using_control_api {
            let _ = self.client.activate_target(&tid).await;
        }
        self.active_target_id = Some(tid.clone());
        self.active_session_id = Some(sid.clone());
        if !url.is_empty() && url != "about:blank" {
            if !using_control_api {
                self.client.page_navigate(&sid, url).await?;
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
            self.wait_document_ready(&sid, 8000).await;
        }
        let info = self.page_meta(&sid).await?;
        Ok(json!({
            "target_id": tid,
            "url": info["url"],
            "title": info["title"],
            "elapsed_ms": started.elapsed().as_millis() as u64
        }))
    }

    async fn navigate(&mut self, url: &str, target_id: Option<&str>) -> Result<Value> {
        let started = Instant::now();
        let (tid, sid) = self.ensure_session(target_id).await?;
        self.client.page_navigate(&sid, url).await?;
        tokio::time::sleep(Duration::from_millis(120)).await;
        self.wait_document_ready(&sid, 8000).await;
        let info = self.page_meta(&sid).await?;
        Ok(json!({
            "target_id": tid,
            "url": info["url"],
            "title": info["title"],
            "elapsed_ms": started.elapsed().as_millis() as u64
        }))
    }

    async fn page_meta(&self, sid: &str) -> Result<Value> {
        Ok(self
            .client
            .runtime_evaluate(
                sid,
                "({ url: location.href, title: document.title, readyState: document.readyState })",
            )
            .await?)
    }

    async fn snapshot(&mut self, target_id: Option<&str>, max_elements: usize) -> Result<Value> {
        let started = Instant::now();
        let (tid, sid) = self.ensure_session(target_id).await?;
        let script = format!(
            r#"(() => {{
                const isVisible = (el) => {{
                    const r = el.getBoundingClientRect();
                    if (r.width < 2 || r.height < 2) return false;
                    const s = getComputedStyle(el);
                    return s.display !== 'none' && s.visibility !== 'hidden' && parseFloat(s.opacity || '1') > 0;
                }};
                const cssPath = (el) => {{
                    if (el.id) return '#' + CSS.escape(el.id);
                    const tag = el.tagName.toLowerCase();
                    if (el.getAttribute('data-testid')) return tag + '[data-testid="' + el.getAttribute('data-testid') + '"]';
                    if (el.getAttribute('name')) return tag + '[name="' + el.getAttribute('name') + '"]';
                    if (el.getAttribute('aria-label')) return tag + '[aria-label="' + el.getAttribute('aria-label').replace(/"/g, '\\"') + '"]';
                    let cur = el, parts = [];
                    while (cur && cur.nodeType === 1 && parts.length < 4) {{
                        let p = cur.tagName.toLowerCase();
                        const sibs = cur.parentElement ? Array.from(cur.parentElement.children).filter(c => c.tagName === cur.tagName) : [];
                        if (sibs.length > 1) p += ':nth-of-type(' + (sibs.indexOf(cur) + 1) + ')';
                        parts.unshift(p);
                        if (cur.parentElement && cur.parentElement.id) {{ parts.unshift('#' + CSS.escape(cur.parentElement.id)); break; }}
                        cur = cur.parentElement;
                    }}
                    return parts.join(' > ');
                }};
                const nodes = Array.from(document.querySelectorAll('a,button,input,textarea,select,[role="button"],[role="link"],[role="textbox"],[contenteditable="true"]'))
                    .filter(isVisible)
                    .slice(0, {max_elements})
                    .map((el, i) => {{
                        const r = el.getBoundingClientRect();
                        return {{
                            index: i + 1,
                            tag: el.tagName.toLowerCase(),
                            type: el.getAttribute('type') || undefined,
                            role: el.getAttribute('role') || undefined,
                            text: (el.innerText || el.getAttribute('aria-label') || el.getAttribute('placeholder') || el.value || '').trim().replace(/\s+/g, ' ').slice(0, 90),
                            href: el.tagName === 'A' ? (el.href || undefined) : undefined,
                            value: (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA') ? String(el.value || '').slice(0, 120) : undefined,
                            selector: cssPath(el),
                            x: Math.round(r.left + r.width / 2),
                            y: Math.round(r.top + r.height / 2)
                        }};
                    }});
                const headings = Array.from(document.querySelectorAll('h1,h2,h3'))
                    .filter(isVisible)
                    .slice(0, 12)
                    .map(h => h.innerText.trim().slice(0, 100));
                const text = (document.body?.innerText || '').replace(/\s+/g, ' ').trim().slice(0, 3500);
                return {{
                    url: location.href,
                    title: document.title,
                    headings,
                    interactive_count: nodes.length,
                    interactive: nodes,
                    text_excerpt: text
                }};
            }})()"#
        );
        let mut val = self.client.runtime_evaluate(&sid, &script).await?;
        if let Some(obj) = val.as_object_mut() {
            obj.insert("target_id".into(), json!(tid));
            obj.insert("elapsed_ms".into(), json!(started.elapsed().as_millis() as u64));
        }
        Ok(val)
    }

    async fn click(
        &mut self,
        selector: Option<&str>,
        text: Option<&str>,
        index: Option<usize>,
        coords: Option<(f64, f64)>,
        target_id: Option<&str>,
    ) -> Result<Value> {
        let started = Instant::now();
        let (_, sid) = self.ensure_session(target_id).await?;
        let (x, y, matched) = if let Some((cx, cy)) = coords {
            (cx, cy, format!("coords({cx},{cy})"))
        } else if let Some(idx) = index {
            if idx == 0 {
                return Err(anyhow!("Snapshot element `index` is 1-based (>= 1)"));
            }
            let js = format!(
                r#"(() => {{
                    const isVisible = (el) => {{
                        const r = el.getBoundingClientRect();
                        if (r.width < 2 || r.height < 2) return false;
                        const s = getComputedStyle(el);
                        return s.display !== 'none' && s.visibility !== 'hidden' && parseFloat(s.opacity || '1') > 0;
                    }};
                    const nodes = Array.from(document.querySelectorAll('a,button,input,textarea,select,[role="button"],[role="link"],[role="textbox"],[contenteditable="true"]')).filter(isVisible);
                    const el = nodes[{zero_idx}];
                    if (!el) return {{ ok: false, count: nodes.length }};
                    el.scrollIntoView({{ block: 'center', inline: 'center' }});
                    const r = el.getBoundingClientRect();
                    return {{ ok: true, x: r.left + r.width / 2, y: r.top + r.height / 2, label: (el.innerText || el.getAttribute('aria-label') || el.tagName).trim().slice(0, 60) }};
                }})()"#,
                zero_idx = idx - 1
            );
            let res = self.client.runtime_evaluate(&sid, &js).await?;
            if !res.get("ok").and_then(Value::as_bool).unwrap_or(false) {
                let count = res.get("count").and_then(Value::as_u64).unwrap_or(0);
                return Err(anyhow!(
                    "Snapshot index {idx} out of range ({count} visible interactive elements)"
                ));
            }
            (
                res["x"].as_f64().unwrap_or(0.0),
                res["y"].as_f64().unwrap_or(0.0),
                res["label"].as_str().unwrap_or("element").to_owned(),
            )
        } else if let Some(sel) = selector {
            let sel_json = serde_json::to_string(sel)?;
            let js = format!(
                r#"(() => {{
                    const el = document.querySelector({sel_json});
                    if (!el) return {{ ok: false }};
                    el.scrollIntoView({{ block: 'center', inline: 'center' }});
                    const r = el.getBoundingClientRect();
                    return {{ ok: true, x: r.left + r.width / 2, y: r.top + r.height / 2, label: (el.innerText || el.getAttribute('aria-label') || el.tagName).trim().slice(0, 60) }};
                }})()"#
            );
            let res = self.client.runtime_evaluate(&sid, &js).await?;
            if !res.get("ok").and_then(Value::as_bool).unwrap_or(false) {
                return Err(anyhow!("Selector not found: {sel}"));
            }
            (
                res["x"].as_f64().unwrap_or(0.0),
                res["y"].as_f64().unwrap_or(0.0),
                res["label"].as_str().unwrap_or(sel).to_owned(),
            )
        } else if let Some(needle) = text {
            let needle_json = serde_json::to_string(needle)?;
            let js = format!(
                r#"(() => {{
                    const q = ({needle_json}).toLowerCase();
                    const els = Array.from(document.querySelectorAll('a,button,[role="button"],[role="link"],input[type="submit"],label,span,div'));
                    const match = els.find(el => {{
                        const r = el.getBoundingClientRect();
                        if (r.width < 2 || r.height < 2) return false;
                        const t = (el.innerText || el.getAttribute('aria-label') || el.value || '').trim().toLowerCase();
                        return t === q || (t.includes(q) && t.length < q.length + 60);
                    }});
                    if (!match) return {{ ok: false }};
                    match.scrollIntoView({{ block: 'center', inline: 'center' }});
                    const r = match.getBoundingClientRect();
                    return {{ ok: true, x: r.left + r.width / 2, y: r.top + r.height / 2, label: (match.innerText || match.tagName).trim().slice(0, 60) }};
                }})()"#
            );
            let res = self.client.runtime_evaluate(&sid, &js).await?;
            if !res.get("ok").and_then(Value::as_bool).unwrap_or(false) {
                return Err(anyhow!("No clickable element matched text: {needle}"));
            }
            (
                res["x"].as_f64().unwrap_or(0.0),
                res["y"].as_f64().unwrap_or(0.0),
                res["label"].as_str().unwrap_or(needle).to_owned(),
            )
        } else {
            return Err(anyhow!(
                "Provide one of `selector`, `text`, `index`, or `x`/`y`"
            ));
        };

        self.client
            .input_mouse_event(&sid, MouseEventType::MouseMoved, x, y, MouseButtonKind::None, 0)
            .await?;
        self.client
            .input_mouse_event(&sid, MouseEventType::MousePressed, x, y, MouseButtonKind::Left, 1)
            .await?;
        self.client
            .input_mouse_event(&sid, MouseEventType::MouseReleased, x, y, MouseButtonKind::Left, 1)
            .await?;

        Ok(json!({
            "clicked": matched,
            "x": x,
            "y": y,
            "elapsed_ms": started.elapsed().as_millis() as u64
        }))
    }

    async fn type_text(
        &mut self,
        text: &str,
        selector: Option<&str>,
        clear: bool,
        submit: bool,
        target_id: Option<&str>,
    ) -> Result<Value> {
        let started = Instant::now();
        let (_, sid) = self.ensure_session(target_id).await?;
        if let Some(sel) = selector {
            let sel_json = serde_json::to_string(sel)?;
            let js = format!(
                r#"(() => {{
                    const el = document.querySelector({sel_json});
                    if (!el) return false;
                    el.scrollIntoView({{ block: 'center' }});
                    el.focus();
                    return true;
                }})()"#
            );
            let ok = self
                .client
                .runtime_evaluate(&sid, &js)
                .await?
                .as_bool()
                .unwrap_or(false);
            if !ok {
                return Err(anyhow!("Input selector not found: {sel}"));
            }
        }
        if clear {
            self.client
                .input_key_event_with_commands(&sid, KeyEventType::KeyDown, "a", None, 4, &["selectAll"])
                .await?;
            self.client
                .input_key_event_with_commands(
                    &sid,
                    KeyEventType::KeyDown,
                    "Backspace",
                    None,
                    0,
                    &["deleteBackward"],
                )
                .await?;
        }
        if !text.is_empty() {
            self.client.input_insert_text(&sid, text).await?;
        }
        if submit {
            self.client
                .input_key_event(&sid, KeyEventType::KeyDown, "Enter", Some("\r"), 0)
                .await?;
            self.client
                .input_key_event(&sid, KeyEventType::KeyUp, "Enter", None, 0)
                .await?;
        }
        Ok(json!({
            "typed_chars": text.chars().count(),
            "cleared": clear,
            "submitted": submit,
            "elapsed_ms": started.elapsed().as_millis() as u64
        }))
    }

    async fn press_key(
        &mut self,
        key: &str,
        modifiers: i32,
        target_id: Option<&str>,
    ) -> Result<Value> {
        let started = Instant::now();
        let (_, sid) = self.ensure_session(target_id).await?;
        let commands: Vec<&str> = match key {
            "Backspace" => vec!["deleteBackward"],
            "Delete" => vec!["deleteForward"],
            _ => vec![],
        };
        let text = if key == "Enter" {
            Some("\r")
        } else if key == " " {
            Some(" ")
        } else {
            None
        };
        self.client
            .input_key_event_with_commands(&sid, KeyEventType::KeyDown, key, text, modifiers, &commands)
            .await?;
        self.client
            .input_key_event_with_commands(&sid, KeyEventType::KeyUp, key, None, modifiers, &[])
            .await?;
        Ok(json!({
            "key": key,
            "elapsed_ms": started.elapsed().as_millis() as u64
        }))
    }

    async fn eval_js(&mut self, expression: &str, target_id: Option<&str>) -> Result<Value> {
        let started = Instant::now();
        let (_, sid) = self.ensure_session(target_id).await?;
        let value = self.client.runtime_evaluate(&sid, expression).await?;
        Ok(json!({
            "value": value,
            "elapsed_ms": started.elapsed().as_millis() as u64
        }))
    }

    async fn screenshot(
        &mut self,
        save_path: Option<&str>,
        target_id: Option<&str>,
    ) -> Result<(Vec<u8>, u64)> {
        let started = Instant::now();
        let (_, sid) = self.ensure_session(target_id).await?;
        let png = self.client.page_capture_screenshot_png(&sid).await?;
        if let Some(p) = save_path {
            let path = PathBuf::from(p);
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::write(&path, &png)?;
        }
        Ok((png, started.elapsed().as_millis() as u64))
    }

    async fn wait_for(
        &mut self,
        selector: Option<&str>,
        text: Option<&str>,
        url_contains: Option<&str>,
        timeout_ms: u64,
        target_id: Option<&str>,
    ) -> Result<Value> {
        let started = Instant::now();
        let (_, sid) = self.ensure_session(target_id).await?;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let sel_json = serde_json::to_string(&selector)?;
        let text_json = serde_json::to_string(&text)?;
        let url_json = serde_json::to_string(&url_contains)?;
        let js = format!(
            r#"(() => {{
                const sel = {sel_json};
                const txt = {text_json};
                const urlSub = {url_json};
                if (urlSub && !location.href.includes(urlSub)) return false;
                if (sel) {{
                    const el = document.querySelector(sel);
                    if (!el) return false;
                    const r = el.getBoundingClientRect();
                    if (r.width === 0 && r.height === 0) return false;
                }}
                if (txt && !(document.body?.innerText || '').includes(txt)) return false;
                return true;
            }})()"#
        );
        while Instant::now() < deadline {
            if let Ok(v) = self.client.runtime_evaluate(&sid, &js).await
                && v.as_bool().unwrap_or(false)
            {
                return Ok(json!({
                    "matched": true,
                    "elapsed_ms": started.elapsed().as_millis() as u64
                }));
            }
            tokio::time::sleep(Duration::from_millis(75)).await;
        }
        Err(anyhow!(
            "Timed out after {timeout_ms}ms waiting for selector={selector:?} text={text:?} url_contains={url_contains:?}"
        ))
    }

    async fn assert_ui(&mut self, args: &Value, target_id: Option<&str>) -> Result<Value> {
        let started = Instant::now();
        let (_, sid) = self.ensure_session(target_id).await?;
        let spec_json = serde_json::to_string(args)?;
        let js = format!(
            r#"(() => {{
                const spec = {spec_json};
                const checks = [];
                const body = document.body?.innerText || '';
                if (spec.url_contains) {{
                    const ok = location.href.includes(spec.url_contains);
                    checks.push({{ check: 'url_contains', expected: spec.url_contains, actual: location.href, passed: ok }});
                }}
                if (spec.title_contains) {{
                    const ok = document.title.includes(spec.title_contains);
                    checks.push({{ check: 'title_contains', expected: spec.title_contains, actual: document.title, passed: ok }});
                }}
                for (const txt of (spec.text_visible || [])) {{
                    checks.push({{ check: 'text_visible', expected: txt, passed: body.includes(txt) }});
                }}
                for (const txt of (spec.text_not_visible || [])) {{
                    checks.push({{ check: 'text_not_visible', expected: txt, passed: !body.includes(txt) }});
                }}
                for (const sel of (spec.selectors_exist || [])) {{
                    const el = document.querySelector(sel);
                    checks.push({{ check: 'selector_exists', selector: sel, passed: !!el }});
                }}
                for (const [sel, expectedVal] of Object.entries(spec.input_values || {{}})) {{
                    const el = document.querySelector(sel);
                    const actual = el ? String(el.value ?? el.innerText ?? '') : null;
                    checks.push({{ check: 'input_value', selector: sel, expected: expectedVal, actual, passed: actual === expectedVal }});
                }}
                const passed = checks.every(c => c.passed);
                return {{ passed, total: checks.length, failed: checks.filter(c => !c.passed).length, checks }};
            }})()"#
        );
        let mut res = self.client.runtime_evaluate(&sid, &js).await?;
        if let Some(obj) = res.as_object_mut() {
            obj.insert("elapsed_ms".into(), json!(started.elapsed().as_millis() as u64));
        }
        Ok(res)
    }

    async fn scroll(
        &mut self,
        selector: Option<&str>,
        dx: f64,
        dy: f64,
        to: Option<&str>,
        target_id: Option<&str>,
    ) -> Result<Value> {
        let started = Instant::now();
        let (_, sid) = self.ensure_session(target_id).await?;
        let sel_json = serde_json::to_string(&selector)?;
        let to_json = serde_json::to_string(&to)?;
        let js = format!(
            r#"(() => {{
                const sel = {sel_json};
                const to = {to_json};
                const el = sel ? document.querySelector(sel) : null;
                if (sel && !el) return {{ ok: false, error: 'Selector not found: ' + sel }};
                if (el) {{
                    if (to === 'top') el.scrollTop = 0;
                    else if (to === 'bottom') el.scrollTop = el.scrollHeight;
                    else el.scrollBy({dx}, {dy});
                    return {{
                        ok: true,
                        scrolled: sel,
                        scrollX: Math.round(el.scrollLeft),
                        scrollY: Math.round(el.scrollTop),
                        scrollHeight: Math.round(el.scrollHeight),
                        clientHeight: Math.round(el.clientHeight)
                    }};
                }}
                if (to === 'top') window.scrollTo(0, 0);
                else if (to === 'bottom') window.scrollTo(0, document.documentElement.scrollHeight || document.body?.scrollHeight || 0);
                else window.scrollBy({dx}, {dy});
                return {{
                    ok: true,
                    scrolled: 'window',
                    scrollX: Math.round(window.scrollX),
                    scrollY: Math.round(window.scrollY),
                    scrollHeight: Math.round(document.documentElement.scrollHeight || document.body?.scrollHeight || 0),
                    clientHeight: Math.round(window.innerHeight || document.documentElement.clientHeight || 0)
                }};
            }})()"#
        );
        let mut res = self.client.runtime_evaluate(&sid, &js).await?;
        if !res.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            let msg = res
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Scroll failed");
            return Err(anyhow!("{msg}"));
        }
        if let Some(obj) = res.as_object_mut() {
            obj.remove("ok");
            obj.insert("elapsed_ms".into(), json!(started.elapsed().as_millis() as u64));
        }
        Ok(res)
    }

    async fn select_option(
        &mut self,
        selector: &str,
        value: &str,
        target_id: Option<&str>,
    ) -> Result<Value> {
        let started = Instant::now();
        let (_, sid) = self.ensure_session(target_id).await?;
        let sel_json = serde_json::to_string(selector)?;
        let val_json = serde_json::to_string(value)?;
        let js = format!(
            r#"(() => {{
                const el = document.querySelector({sel_json});
                if (!el) return {{ ok: false, error: 'Selector not found' }};
                const targetVal = {val_json};
                if (el.tagName === 'SELECT') {{
                    const lower = targetVal.trim().toLowerCase();
                    const opt = Array.from(el.options).find(o => o.value === targetVal)
                        || Array.from(el.options).find(o => (o.textContent || '').trim().toLowerCase() === lower);
                    if (!opt) return {{ ok: false, error: 'Option not found: ' + targetVal }};
                    el.value = opt.value;
                    el.dispatchEvent(new Event('input', {{ bubbles: true }}));
                    el.dispatchEvent(new Event('change', {{ bubbles: true }}));
                    return {{ ok: true, tag: 'select', value: el.value, label: (opt.textContent || '').trim() }};
                }}
                if (el.tagName === 'INPUT' && (el.type === 'checkbox' || el.type === 'radio')) {{
                    const lower = targetVal.trim().toLowerCase();
                    const desired = lower === 'toggle' ? !el.checked : (lower === 'true' || lower === '1' || lower === 'on' || lower === 'checked');
                    if (el.checked !== desired) {{
                        el.checked = desired;
                    }}
                    el.dispatchEvent(new Event('input', {{ bubbles: true }}));
                    el.dispatchEvent(new Event('change', {{ bubbles: true }}));
                    return {{ ok: true, tag: el.type, checked: el.checked, value: el.value }};
                }}
                return {{ ok: false, error: 'Element is not a <select>, checkbox, or radio input' }};
            }})()"#
        );
        let mut res = self.client.runtime_evaluate(&sid, &js).await?;
        if !res.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            let msg = res
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Select failed");
            return Err(anyhow!("{msg}: {selector}"));
        }
        if let Some(obj) = res.as_object_mut() {
            obj.remove("ok");
            obj.insert("selector".into(), json!(selector));
            obj.insert("elapsed_ms".into(), json!(started.elapsed().as_millis() as u64));
        }
        Ok(res)
    }

    async fn activate_tab(&mut self, target_id: &str) -> Result<Value> {
        let started = Instant::now();
        self.client.activate_target(target_id).await?;
        let sid = self.client.attach_to_target(target_id).await?;
        let _ = self.client.page_enable(&sid).await;
        self.active_target_id = Some(target_id.to_owned());
        self.active_session_id = Some(sid.clone());
        let meta = self.page_meta(&sid).await.unwrap_or_else(|_| json!({}));
        Ok(json!({
            "activated": true,
            "target_id": target_id,
            "url": meta.get("url"),
            "title": meta.get("title"),
            "elapsed_ms": started.elapsed().as_millis() as u64
        }))
    }

    async fn close_tab(&mut self, target_id: &str) -> Result<Value> {
        let started = Instant::now();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()?;
        let closed = match http
            .get(format!("{}/json/close/{}", self.cdp_http_url, target_id))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => true,
            _ => self.client.close_target(target_id).await.unwrap_or(false),
        };
        if self.active_target_id.as_deref() == Some(target_id) {
            self.active_target_id = None;
            self.active_session_id = None;
        }
        if !closed {
            return Err(anyhow!("Failed to close tab target: {target_id}"));
        }
        Ok(json!({
            "closed": true,
            "target_id": target_id,
            "elapsed_ms": started.elapsed().as_millis() as u64
        }))
    }

    async fn run_steps(
        &mut self,
        steps: &[Value],
        stop_on_error: bool,
        snapshot_after: bool,
        target_id: Option<&str>,
    ) -> Result<Value> {
        let started = Instant::now();
        let mut cur_target = target_id.map(str::to_owned);
        let mut results = Vec::with_capacity(steps.len());
        let mut completed = 0usize;
        let mut failed = 0usize;

        for (idx, step) in steps.iter().enumerate() {
            let action = step
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let step_tid = step
                .get("target_id")
                .and_then(Value::as_str)
                .or(cur_target.as_deref())
                .map(str::to_owned);
            let step_started = Instant::now();

            let res: Result<Value> = match action {
                "open_tab" | "open" => {
                    let url = step.get("url").and_then(Value::as_str).unwrap_or("about:blank");
                    let out = self.open_tab(url).await;
                    if let Ok(ref v) = out
                        && let Some(tid) = v.get("target_id").and_then(Value::as_str)
                    {
                        cur_target = Some(tid.to_owned());
                    }
                    out
                }
                "activate_tab" | "focus" => {
                    let tid = step
                        .get("target_id")
                        .and_then(Value::as_str)
                        .ok_or_else(|| anyhow!("activate_tab requires target_id"))?;
                    let out = self.activate_tab(tid).await;
                    if out.is_ok() {
                        cur_target = Some(tid.to_owned());
                    }
                    out
                }
                "close_tab" | "close" => {
                    let tid = step_tid
                        .as_deref()
                        .ok_or_else(|| anyhow!("close_tab requires target_id"))?;
                    let out = self.close_tab(tid).await;
                    if out.is_ok() && cur_target.as_deref() == Some(tid) {
                        cur_target = None;
                    }
                    out
                }
                "navigate" => {
                    let url = step.get("url").and_then(Value::as_str).unwrap_or("about:blank");
                    self.navigate(url, step_tid.as_deref()).await
                }
                "click" => {
                    let coords = match (
                        step.get("x").and_then(Value::as_f64),
                        step.get("y").and_then(Value::as_f64),
                    ) {
                        (Some(x), Some(y)) => Some((x, y)),
                        _ => None,
                    };
                    let index = step.get("index").and_then(Value::as_u64).map(|n| n as usize);
                    self.click(
                        step.get("selector").and_then(Value::as_str),
                        step.get("text").and_then(Value::as_str),
                        index,
                        coords,
                        step_tid.as_deref(),
                    )
                    .await
                }
                "type" => {
                    self.type_text(
                        step.get("text").and_then(Value::as_str).unwrap_or(""),
                        step.get("selector").and_then(Value::as_str),
                        step.get("clear").and_then(Value::as_bool).unwrap_or(false),
                        step.get("submit").and_then(Value::as_bool).unwrap_or(false),
                        step_tid.as_deref(),
                    )
                    .await
                }
                "press_key" | "key" => {
                    let key = step.get("key").and_then(Value::as_str).unwrap_or("Enter");
                    let mods = step.get("modifiers").and_then(Value::as_i64).unwrap_or(0) as i32;
                    self.press_key(key, mods, step_tid.as_deref()).await
                }
                "scroll" => {
                    let dx = step.get("dx").and_then(Value::as_f64).unwrap_or(0.0);
                    let dy = step.get("dy").and_then(Value::as_f64).unwrap_or(500.0);
                    self.scroll(
                        step.get("selector").and_then(Value::as_str),
                        dx,
                        dy,
                        step.get("to").and_then(Value::as_str),
                        step_tid.as_deref(),
                    )
                    .await
                }
                "select" => {
                    let sel = step
                        .get("selector")
                        .and_then(Value::as_str)
                        .ok_or_else(|| anyhow!("select requires selector"))?;
                    let val = step
                        .get("value")
                        .and_then(Value::as_str)
                        .ok_or_else(|| anyhow!("select requires value"))?;
                    self.select_option(sel, val, step_tid.as_deref()).await
                }
                "wait_for" | "wait" => {
                    self.wait_for(
                        step.get("selector").and_then(Value::as_str),
                        step.get("text").and_then(Value::as_str),
                        step.get("url_contains").and_then(Value::as_str),
                        step.get("timeout_ms").and_then(Value::as_u64).unwrap_or(5000),
                        step_tid.as_deref(),
                    )
                    .await
                }
                "assert" | "assert_ui" => {
                    let out = self.assert_ui(step, step_tid.as_deref()).await?;
                    if out.get("passed").and_then(Value::as_bool).unwrap_or(false) {
                        Ok(out)
                    } else {
                        Err(anyhow!("{}", serde_json::to_string(&out)?))
                    }
                }
                "eval" => {
                    let expr = step
                        .get("expression")
                        .and_then(Value::as_str)
                        .ok_or_else(|| anyhow!("eval requires expression"))?;
                    self.eval_js(expr, step_tid.as_deref()).await
                }
                "snapshot" => {
                    let max_el = step
                        .get("max_elements")
                        .and_then(Value::as_u64)
                        .unwrap_or(60)
                        .min(200) as usize;
                    self.snapshot(step_tid.as_deref(), max_el).await
                }
                "screenshot" => {
                    let default_shot = std::env::temp_dir().join("solar-ui-test.png");
                    let out_path = step
                        .get("path")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| default_shot.to_string_lossy().into_owned());
                    let (png, ms) = self.screenshot(Some(&out_path), step_tid.as_deref()).await?;
                    Ok(json!({ "path": out_path, "bytes": png.len(), "elapsed_ms": ms }))
                }
                other => Err(anyhow!("Unknown step action: {other}")),
            };

            let ms = step_started.elapsed().as_millis() as u64;
            match res {
                Ok(data) => {
                    completed += 1;
                    results.push(json!({
                        "index": idx + 1,
                        "action": action,
                        "ok": true,
                        "elapsed_ms": ms,
                        "result": data
                    }));
                }
                Err(err) => {
                    failed += 1;
                    results.push(json!({
                        "index": idx + 1,
                        "action": action,
                        "ok": false,
                        "elapsed_ms": ms,
                        "error": err.to_string()
                    }));
                    if stop_on_error {
                        break;
                    }
                }
            }
        }

        let mut out = json!({
            "ok": failed == 0,
            "completed": completed,
            "failed": failed,
            "total": steps.len(),
            "elapsed_ms": started.elapsed().as_millis() as u64,
            "steps": results
        });
        if snapshot_after
            && let Ok(snap) = self.snapshot(cur_target.as_deref(), 60).await
            && let Some(obj) = out.as_object_mut()
        {
            obj.insert("final_snapshot".into(), snap);
        }
        Ok(out)
    }
}

fn ws_to_http_base(ws_url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(ws_url).ok()?;
    let host = parsed.host_str()?;
    let port = parsed.port()?;
    Some(format!("http://{host}:{port}"))
}

fn load_runtime_discovery() -> Option<RuntimeDiscovery> {
    let runtime_path = dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Solar")
        .join("runtime.json");
    let raw = std::fs::read_to_string(&runtime_path).ok()?;
    serde_json::from_str::<RuntimeDiscovery>(&raw).ok()
}

fn resolve_control_url_from_discovery(
    http_url: &str,
    env_ctrl: Option<&str>,
    disc: Option<&RuntimeDiscovery>,
) -> Option<String> {
    if let Some(c) = env_ctrl.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(c.to_owned());
    }
    disc.filter(|d| d.cdp_http_url.as_deref() == Some(http_url))
        .and_then(|d| d.control_http_url.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn resolve_control_token_from_discovery(
    http_url: &str,
    env_tok: Option<&str>,
    disc: Option<&RuntimeDiscovery>,
) -> Option<String> {
    if let Some(t) = env_tok.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(t.to_owned());
    }
    disc.filter(|d| d.cdp_http_url.as_deref() == Some(http_url))
        .and_then(|d| d.control_token.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

#[derive(Debug, Default, PartialEq)]
struct CliFlags {
    positionals: Vec<String>,
    target: Option<String>,
    selector: Option<String>,
    text: Option<String>,
    url: Option<String>,
    to: Option<String>,
    xy: Option<(f64, f64)>,
    dx: f64,
    dy: Option<f64>,
    index: Option<usize>,
    max: Option<usize>,
    timeout_ms: Option<u64>,
    modifiers: i32,
    clear: bool,
    submit: bool,
    snapshot: bool,
    continue_on_error: bool,
}

fn parse_cli_flags(args: &[String]) -> Result<CliFlags> {
    let mut flags = CliFlags::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--target" => {
                i += 1;
                flags.target = Some(args.get(i).ok_or_else(|| anyhow!("--target requires a value"))?.clone());
            }
            "--selector" => {
                i += 1;
                flags.selector = Some(args.get(i).ok_or_else(|| anyhow!("--selector requires a value"))?.clone());
            }
            "--text" => {
                i += 1;
                flags.text = Some(args.get(i).ok_or_else(|| anyhow!("--text requires a value"))?.clone());
            }
            "--url" => {
                i += 1;
                flags.url = Some(args.get(i).ok_or_else(|| anyhow!("--url requires a value"))?.clone());
            }
            "--to" => {
                i += 1;
                flags.to = Some(args.get(i).ok_or_else(|| anyhow!("--to requires top or bottom"))?.clone());
            }
            "--dx" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| anyhow!("--dx requires a number"))?;
                flags.dx = raw.parse().map_err(|_| anyhow!("Invalid --dx value: {raw}"))?;
            }
            "--dy" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| anyhow!("--dy requires a number"))?;
                flags.dy = Some(raw.parse().map_err(|_| anyhow!("Invalid --dy value: {raw}"))?);
            }
            "--index" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| anyhow!("--index requires a 1-based integer"))?;
                flags.index = Some(raw.parse().map_err(|_| anyhow!("Invalid --index value: {raw}"))?);
            }
            "--xy" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| anyhow!("--xy requires x,y"))?;
                let (xs, ys) = raw.split_once(',').ok_or_else(|| anyhow!("--xy must be formatted as x,y"))?;
                let x: f64 = xs.trim().parse().map_err(|_| anyhow!("Invalid x coordinate in --xy: {raw}"))?;
                let y: f64 = ys.trim().parse().map_err(|_| anyhow!("Invalid y coordinate in --xy: {raw}"))?;
                flags.xy = Some((x, y));
            }
            "--max" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| anyhow!("--max requires an integer"))?;
                flags.max = Some(raw.parse().map_err(|_| anyhow!("Invalid --max value: {raw}"))?);
            }
            "--timeout" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| anyhow!("--timeout requires milliseconds"))?;
                flags.timeout_ms = Some(raw.parse().map_err(|_| anyhow!("Invalid --timeout value: {raw}"))?);
            }
            "--modifiers" => {
                i += 1;
                let raw = args.get(i).ok_or_else(|| anyhow!("--modifiers requires an integer"))?;
                flags.modifiers = raw.parse().map_err(|_| anyhow!("Invalid --modifiers value: {raw}"))?;
            }
            "--clear" => flags.clear = true,
            "--submit" => flags.submit = true,
            "--snapshot" => flags.snapshot = true,
            "--continue-on-error" => flags.continue_on_error = true,
            "--json" => {}
            other => flags.positionals.push(other.to_owned()),
        }
        i += 1;
    }
    Ok(flags)
}

fn detect_solar_debug_port_from_ps() -> Option<u16> {
    #[cfg(unix)]
    {
        let out = Command::new("ps").args(["-axo", "command="]).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            if line.contains("Solar/Profiles") && line.contains("--remote-debugging-port=") {
                for tok in line.split_whitespace() {
                    if let Some(port_str) = tok.strip_prefix("--remote-debugging-port=")
                        && let Ok(port) = port_str.parse::<u16>()
                    {
                        return Some(port);
                    }
                }
            }
        }
    }
    None
}

fn mcp_tools_manifest() -> Value {
    json!([
        {
            "name": "solar_status",
            "description": "Check running Solar Browser status, CDP endpoint, and open tabs.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "solar_list_tabs",
            "description": "List all open page tabs in Solar Browser with target_id, title, and URL.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "solar_open_tab",
            "description": "Open a new tab in Solar Browser and navigate to a URL.",
            "inputSchema": {
                "type": "object",
                "properties": { "url": { "type": "string", "description": "URL to open" } },
                "required": ["url"]
            }
        },
        {
            "name": "solar_navigate",
            "description": "Navigate the active (or specified) Solar tab to a URL and wait for document load.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": { "type": "string" },
                    "target_id": { "type": "string" }
                },
                "required": ["url"]
            }
        },
        {
            "name": "solar_snapshot",
            "description": "Fast structured UI snapshot: URL, title, headings, visible text excerpt, and numbered interactive DOM elements with CSS selectors and (x, y) coordinates.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target_id": { "type": "string" },
                    "max_elements": { "type": "integer", "default": 60 }
                }
            }
        },
        {
            "name": "solar_click",
            "description": "Click a UI element in Solar by CSS selector, visible text label, 1-based snapshot index, or (x, y) coordinates.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "selector": { "type": "string" },
                    "text": { "type": "string" },
                    "index": { "type": "integer", "description": "1-based index from solar_snapshot interactive elements" },
                    "x": { "type": "number" },
                    "y": { "type": "number" },
                    "target_id": { "type": "string" }
                }
            }
        },
        {
            "name": "solar_type",
            "description": "Focus an input (optional selector), optionally clear existing value, type text, and optionally submit with Enter.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string" },
                    "selector": { "type": "string" },
                    "clear": { "type": "boolean", "default": false },
                    "submit": { "type": "boolean", "default": false },
                    "target_id": { "type": "string" }
                },
                "required": ["text"]
            }
        },
        {
            "name": "solar_press_key",
            "description": "Send a keyboard key press (Backspace, Delete, Enter, Tab, Escape, ArrowDown, etc.) to Solar.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string" },
                    "modifiers": { "type": "integer", "default": 0 },
                    "target_id": { "type": "string" }
                },
                "required": ["key"]
            }
        },
        {
            "name": "solar_eval",
            "description": "Evaluate JavaScript in the active Solar tab and return the JSON result.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "expression": { "type": "string" },
                    "target_id": { "type": "string" }
                },
                "required": ["expression"]
            }
        },
        {
            "name": "solar_screenshot",
            "description": "Capture a PNG screenshot of the active Solar tab (returns image block and optionally saves to path).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "target_id": { "type": "string" }
                }
            }
        },
        {
            "name": "solar_wait_for",
            "description": "Wait deterministically for a CSS selector, visible text, or URL substring.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "selector": { "type": "string" },
                    "text": { "type": "string" },
                    "url_contains": { "type": "string" },
                    "timeout_ms": { "type": "integer", "default": 5000 },
                    "target_id": { "type": "string" }
                }
            }
        },
        {
            "name": "solar_assert_ui",
            "description": "Run fast batch UI test assertions in one round-trip: url_contains, title_contains, text_visible, text_not_visible, selectors_exist, input_values.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url_contains": { "type": "string" },
                    "title_contains": { "type": "string" },
                    "text_visible": { "type": "array", "items": { "type": "string" } },
                    "text_not_visible": { "type": "array", "items": { "type": "string" } },
                    "selectors_exist": { "type": "array", "items": { "type": "string" } },
                    "input_values": { "type": "object", "additionalProperties": { "type": "string" } },
                    "target_id": { "type": "string" }
                }
            }
        },
        {
            "name": "solar_scroll",
            "description": "Scroll the active Solar page or a specific scrollable container by (dx, dy) pixels or jump to top/bottom.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "selector": { "type": "string" },
                    "dx": { "type": "number", "default": 0 },
                    "dy": { "type": "number", "default": 500 },
                    "to": { "type": "string", "enum": ["top", "bottom"] },
                    "target_id": { "type": "string" }
                }
            }
        },
        {
            "name": "solar_select",
            "description": "Select a <select> option by value or visible label, or set/toggle a checkbox or radio input ('true', 'false', 'toggle').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "selector": { "type": "string" },
                    "value": { "type": "string" },
                    "target_id": { "type": "string" }
                },
                "required": ["selector", "value"]
            }
        },
        {
            "name": "solar_activate_tab",
            "description": "Focus/activate an open Solar tab by target_id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target_id": { "type": "string" }
                },
                "required": ["target_id"]
            }
        },
        {
            "name": "solar_close_tab",
            "description": "Close an open Solar tab cleanly by target_id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target_id": { "type": "string" }
                },
                "required": ["target_id"]
            }
        },
        {
            "name": "solar_run_steps",
            "description": "Execute a batch of browser actions (open_tab, navigate, click, type, press_key, scroll, select, wait_for, assert, eval, snapshot, activate_tab, close_tab, screenshot) in ONE round-trip over a persistent CDP session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "steps": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "action": { "type": "string" }
                            },
                            "required": ["action"]
                        }
                    },
                    "stop_on_error": { "type": "boolean", "default": true },
                    "snapshot_after": { "type": "boolean", "default": false },
                    "target_id": { "type": "string" }
                },
                "required": ["steps"]
            }
        }
    ])
}

async fn execute_tool(
    bridge: &mut Option<SolarBridge>,
    name: &str,
    args: &Value,
) -> Result<Value> {
    if bridge.is_none() {
        *bridge = Some(SolarBridge::connect().await?);
    }
    let b = bridge.as_mut().unwrap();
    let tid = args.get("target_id").and_then(Value::as_str);

    match name {
        "solar_status" => {
            let tabs = b.list_tabs().await?;
            Ok(json!({
                "content": [{
                    "type": "text",
                    "text": serde_json::to_string_pretty(&json!({
                        "connected": true,
                        "cdp_ws_url": b.cdp_ws_url,
                        "cdp_http_url": b.cdp_http_url,
                        "tab_count": tabs.len(),
                        "tabs": tabs
                    }))?
                }]
            }))
        }
        "solar_list_tabs" => {
            let tabs = b.list_tabs().await?;
            Ok(text_content(&json!({ "tabs": tabs })))
        }
        "solar_open_tab" => {
            let url = args.get("url").and_then(Value::as_str).unwrap_or("about:blank");
            Ok(text_content(&b.open_tab(url).await?))
        }
        "solar_navigate" => {
            let url = args
                .get("url")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("Missing required `url`"))?;
            Ok(text_content(&b.navigate(url, tid).await?))
        }
        "solar_snapshot" => {
            let max_el = args
                .get("max_elements")
                .and_then(Value::as_u64)
                .unwrap_or(60)
                .min(200) as usize;
            Ok(text_content(&b.snapshot(tid, max_el).await?))
        }
        "solar_click" => {
            let selector = args.get("selector").and_then(Value::as_str);
            let text = args.get("text").and_then(Value::as_str);
            let index = args.get("index").and_then(Value::as_u64).map(|n| n as usize);
            let coords = match (args.get("x").and_then(Value::as_f64), args.get("y").and_then(Value::as_f64)) {
                (Some(x), Some(y)) => Some((x, y)),
                _ => None,
            };
            Ok(text_content(&b.click(selector, text, index, coords, tid).await?))
        }
        "solar_type" => {
            let text = args
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("Missing required `text`"))?;
            let selector = args.get("selector").and_then(Value::as_str);
            let clear = args.get("clear").and_then(Value::as_bool).unwrap_or(false);
            let submit = args.get("submit").and_then(Value::as_bool).unwrap_or(false);
            Ok(text_content(&b.type_text(text, selector, clear, submit, tid).await?))
        }
        "solar_press_key" => {
            let key = args
                .get("key")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("Missing required `key`"))?;
            let mods = args.get("modifiers").and_then(Value::as_i64).unwrap_or(0) as i32;
            Ok(text_content(&b.press_key(key, mods, tid).await?))
        }
        "solar_eval" => {
            let expr = args
                .get("expression")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("Missing required `expression`"))?;
            Ok(text_content(&b.eval_js(expr, tid).await?))
        }
        "solar_screenshot" => {
            let save_path = args.get("path").and_then(Value::as_str);
            let (png, elapsed_ms) = b.screenshot(save_path, tid).await?;
            let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
            Ok(json!({
                "content": [
                    {
                        "type": "text",
                        "text": serde_json::to_string(&json!({
                            "bytes": png.len(),
                            "path": save_path,
                            "elapsed_ms": elapsed_ms
                        }))?
                    },
                    {
                        "type": "image",
                        "data": b64,
                        "mimeType": "image/png"
                    }
                ]
            }))
        }
        "solar_wait_for" => {
            let selector = args.get("selector").and_then(Value::as_str);
            let text = args.get("text").and_then(Value::as_str);
            let url_contains = args.get("url_contains").and_then(Value::as_str);
            let timeout_ms = args.get("timeout_ms").and_then(Value::as_u64).unwrap_or(5000);
            Ok(text_content(
                &b.wait_for(selector, text, url_contains, timeout_ms, tid).await?,
            ))
        }
        "solar_assert_ui" => {
            let res = b.assert_ui(args, tid).await?;
            let is_err = !res.get("passed").and_then(Value::as_bool).unwrap_or(false);
            Ok(json!({
                "isError": is_err,
                "content": [{
                    "type": "text",
                    "text": serde_json::to_string_pretty(&res)?
                }]
            }))
        }
        "solar_scroll" => {
            let selector = args.get("selector").and_then(Value::as_str);
            let dx = args.get("dx").and_then(Value::as_f64).unwrap_or(0.0);
            let dy = args.get("dy").and_then(Value::as_f64).unwrap_or(500.0);
            let to = args.get("to").and_then(Value::as_str);
            Ok(text_content(&b.scroll(selector, dx, dy, to, tid).await?))
        }
        "solar_select" => {
            let selector = args
                .get("selector")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("Missing required `selector`"))?;
            let value = args
                .get("value")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("Missing required `value`"))?;
            Ok(text_content(&b.select_option(selector, value, tid).await?))
        }
        "solar_activate_tab" => {
            let target = tid.ok_or_else(|| anyhow!("Missing required `target_id`"))?;
            Ok(text_content(&b.activate_tab(target).await?))
        }
        "solar_close_tab" => {
            let target = tid.ok_or_else(|| anyhow!("Missing required `target_id`"))?;
            Ok(text_content(&b.close_tab(target).await?))
        }
        "solar_run_steps" => {
            let steps = args
                .get("steps")
                .and_then(Value::as_array)
                .ok_or_else(|| anyhow!("Missing required `steps` array"))?;
            let stop_on_error = args
                .get("stop_on_error")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let snapshot_after = args
                .get("snapshot_after")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let res = b.run_steps(steps, stop_on_error, snapshot_after, tid).await?;
            let is_err = !res.get("ok").and_then(Value::as_bool).unwrap_or(false);
            Ok(json!({
                "isError": is_err,
                "content": [{
                    "type": "text",
                    "text": serde_json::to_string_pretty(&res)?
                }]
            }))
        }
        other => Err(anyhow!("Unknown Solar MCP tool: {other}")),
    }
}

fn text_content(val: &Value) -> Value {
    json!({
        "content": [{
            "type": "text",
            "text": serde_json::to_string_pretty(val).unwrap_or_else(|_| val.to_string())
        }]
    })
}

async fn run_mcp_stdio_server() -> Result<()> {
    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();
    let mut bridge: Option<SolarBridge> = None;

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        // JSON-RPC notifications have no id and expect no response
        if id.is_none() {
            continue;
        }
        let id_val = id.unwrap();

        let response = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION }
                }
            }),
            "ping" => json!({ "jsonrpc": "2.0", "id": id_val, "result": {} }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "result": { "tools": mcp_tools_manifest() }
            }),
            "tools/call" => {
                let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let tool_args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                match execute_tool(&mut bridge, tool_name, &tool_args).await {
                    Ok(result) => json!({ "jsonrpc": "2.0", "id": id_val, "result": result }),
                    Err(err) => {
                        // Drop cached connection on transport error so next call reconnects cleanly
                        bridge = None;
                        json!({
                            "jsonrpc": "2.0",
                            "id": id_val,
                            "result": {
                                "isError": true,
                                "content": [{ "type": "text", "text": format!("Error: {err}") }]
                            }
                        })
                    }
                }
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "error": { "code": -32601, "message": format!("Method not found: {method}") }
            }),
        };

        let mut serialized = serde_json::to_string(&response)?;
        serialized.push('\n');
        stdout.write_all(serialized.as_bytes()).await?;
        stdout.flush().await?;
    }
    Ok(())
}

/// Fast declarative JSON UI test suite runner (`solar-mcp test suite.json`).
#[derive(Debug, Deserialize)]
struct UiTestSuite {
    name: String,
    #[serde(default)]
    open_new_tab: bool,
    steps: Vec<Value>,
}

async fn run_ui_test_suite(path: &str) -> Result<()> {
    let started = Instant::now();
    let raw = std::fs::read_to_string(path)?;
    let suite: UiTestSuite = serde_json::from_str(&raw)?;
    let mut bridge = SolarBridge::connect().await?;

    if suite.open_new_tab {
        bridge.open_tab("about:blank").await?;
    }

    println!("Running Solar UI suite: {} ({} steps)", suite.name, suite.steps.len());
    let mut passed = 0usize;
    let mut failed = 0usize;

    for (idx, step) in suite.steps.iter().enumerate() {
        let action = step.get("action").and_then(Value::as_str).unwrap_or("unknown");
        let label = step
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(action);
        let step_start = Instant::now();
        let res = match action {
            "navigate" => {
                let url = step.get("url").and_then(Value::as_str).unwrap_or("about:blank");
                bridge.navigate(url, None).await
            }
            "click" => {
                let coords = match (step.get("x").and_then(Value::as_f64), step.get("y").and_then(Value::as_f64)) {
                    (Some(x), Some(y)) => Some((x, y)),
                    _ => None,
                };
                let index = step.get("index").and_then(Value::as_u64).map(|n| n as usize);
                bridge
                    .click(
                        step.get("selector").and_then(Value::as_str),
                        step.get("text").and_then(Value::as_str),
                        index,
                        coords,
                        None,
                    )
                    .await
            }
            "type" => {
                bridge
                    .type_text(
                        step.get("text").and_then(Value::as_str).unwrap_or(""),
                        step.get("selector").and_then(Value::as_str),
                        step.get("clear").and_then(Value::as_bool).unwrap_or(false),
                        step.get("submit").and_then(Value::as_bool).unwrap_or(false),
                        None,
                    )
                    .await
            }
            "press_key" => {
                let key = step.get("key").and_then(Value::as_str).unwrap_or("Enter");
                let mods = step.get("modifiers").and_then(Value::as_i64).unwrap_or(0) as i32;
                bridge.press_key(key, mods, None).await
            }
            "wait_for" => {
                bridge
                    .wait_for(
                        step.get("selector").and_then(Value::as_str),
                        step.get("text").and_then(Value::as_str),
                        step.get("url_contains").and_then(Value::as_str),
                        step.get("timeout_ms").and_then(Value::as_u64).unwrap_or(5000),
                        None,
                    )
                    .await
            }
            "assert" => {
                let out = bridge.assert_ui(step, None).await?;
                if out.get("passed").and_then(Value::as_bool).unwrap_or(false) {
                    Ok(out)
                } else {
                    Err(anyhow!("{}", serde_json::to_string(&out)?))
                }
            }
            "scroll" => {
                let dx = step.get("dx").and_then(Value::as_f64).unwrap_or(0.0);
                let dy = step.get("dy").and_then(Value::as_f64).unwrap_or(500.0);
                bridge
                    .scroll(
                        step.get("selector").and_then(Value::as_str),
                        dx,
                        dy,
                        step.get("to").and_then(Value::as_str),
                        None,
                    )
                    .await
            }
            "select" => {
                let sel = step
                    .get("selector")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("select step requires selector"))?;
                let val = step
                    .get("value")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("select step requires value"))?;
                bridge.select_option(sel, val, None).await
            }
            "eval" => {
                let expr = step
                    .get("expression")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("eval step requires expression"))?;
                bridge.eval_js(expr, None).await
            }
            "snapshot" => {
                let max_el = step
                    .get("max_elements")
                    .and_then(Value::as_u64)
                    .unwrap_or(60)
                    .min(200) as usize;
                bridge.snapshot(None, max_el).await
            }
            "open_tab" => {
                let url = step.get("url").and_then(Value::as_str).unwrap_or("about:blank");
                bridge.open_tab(url).await
            }
            "activate_tab" => {
                let tid = step
                    .get("target_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("activate_tab step requires target_id"))?;
                bridge.activate_tab(tid).await
            }
            "close_tab" => {
                let tid = step
                    .get("target_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("close_tab step requires target_id"))?;
                bridge.close_tab(tid).await
            }
            "screenshot" => {
                let default_shot = std::env::temp_dir().join("solar-ui-test.png");
                let out_path = step
                    .get("path")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| default_shot.to_string_lossy().into_owned());
                let (png, ms) = bridge.screenshot(Some(&out_path), None).await?;
                Ok(json!({ "path": out_path, "bytes": png.len(), "elapsed_ms": ms }))
            }
            other => Err(anyhow!("Unknown test action: {other}")),
        };

        let ms = step_start.elapsed().as_millis();
        match res {
            Ok(_) => {
                passed += 1;
                println!("  [PASS] {}. {} ({ms}ms)", idx + 1, label);
            }
            Err(err) => {
                failed += 1;
                eprintln!("  [FAIL] {}. {} ({ms}ms): {err}", idx + 1, label);
            }
        }
    }

    let total_ms = started.elapsed().as_millis();
    println!(
        "Summary: {passed} passed, {failed} failed ({total_ms}ms total)"
    );
    if failed > 0 {
        std::process::exit(1);
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        None | Some("serve") => run_mcp_stdio_server().await,
        Some("status") => {
            let b = SolarBridge::connect().await?;
            let tabs = b.list_tabs().await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "connected": true,
                    "cdp_ws_url": b.cdp_ws_url,
                    "cdp_http_url": b.cdp_http_url,
                    "control_http_url": b.control_http_url,
                    "tabs": tabs
                }))?
            );
            Ok(())
        }
        Some("tabs") => {
            let b = SolarBridge::connect().await?;
            let tabs = b.list_tabs().await?;
            println!("{}", serde_json::to_string_pretty(&json!({ "tabs": tabs }))?);
            Ok(())
        }
        Some("open") => {
            let url = args
                .get(2)
                .ok_or_else(|| anyhow!("Usage: solar-mcp open <url>"))?;
            let mut b = SolarBridge::connect().await?;
            let out = b.open_tab(url).await?;
            println!("{}", serde_json::to_string_pretty(&out)?);
            Ok(())
        }
        Some("snapshot") => {
            let flags = parse_cli_flags(&args[2..])?;
            let mut b = SolarBridge::connect().await?;
            if let Some(url) = flags.positionals.first().filter(|s| !s.starts_with('-')) {
                b.navigate(url, flags.target.as_deref()).await?;
            }
            let max_el = flags.max.unwrap_or(60).min(200);
            let snap = b.snapshot(flags.target.as_deref(), max_el).await?;
            println!("{}", serde_json::to_string_pretty(&snap)?);
            Ok(())
        }
        Some("navigate") => {
            let flags = parse_cli_flags(&args[2..])?;
            let url = flags
                .positionals
                .first()
                .ok_or_else(|| anyhow!("Usage: solar-mcp navigate <url> [--target <id>]"))?;
            let mut b = SolarBridge::connect().await?;
            let out = b.navigate(url, flags.target.as_deref()).await?;
            println!("{}", serde_json::to_string_pretty(&out)?);
            Ok(())
        }
        Some("click") => {
            let flags = parse_cli_flags(&args[2..])?;
            let mut b = SolarBridge::connect().await?;
            let out = b
                .click(
                    flags.selector.as_deref(),
                    flags.text.as_deref(),
                    flags.index,
                    flags.xy,
                    flags.target.as_deref(),
                )
                .await?;
            println!("{}", serde_json::to_string_pretty(&out)?);
            Ok(())
        }
        Some("type") => {
            let flags = parse_cli_flags(&args[2..])?;
            let text = flags
                .positionals
                .first()
                .or(flags.text.as_ref())
                .ok_or_else(|| {
                    anyhow!(
                        "Usage: solar-mcp type <text> [--selector <css>] [--clear] [--submit] [--target <id>]"
                    )
                })?;
            let mut b = SolarBridge::connect().await?;
            let out = b
                .type_text(
                    text,
                    flags.selector.as_deref(),
                    flags.clear,
                    flags.submit,
                    flags.target.as_deref(),
                )
                .await?;
            println!("{}", serde_json::to_string_pretty(&out)?);
            Ok(())
        }
        Some("key") => {
            let flags = parse_cli_flags(&args[2..])?;
            let key = flags
                .positionals
                .first()
                .ok_or_else(|| anyhow!("Usage: solar-mcp key <KeyName> [--modifiers <n>] [--target <id>]"))?;
            let mut b = SolarBridge::connect().await?;
            let out = b
                .press_key(key, flags.modifiers, flags.target.as_deref())
                .await?;
            println!("{}", serde_json::to_string_pretty(&out)?);
            Ok(())
        }
        Some("wait") => {
            let flags = parse_cli_flags(&args[2..])?;
            let mut b = SolarBridge::connect().await?;
            let out = b
                .wait_for(
                    flags.selector.as_deref(),
                    flags.text.as_deref(),
                    flags.url.as_deref(),
                    flags.timeout_ms.unwrap_or(5000),
                    flags.target.as_deref(),
                )
                .await?;
            println!("{}", serde_json::to_string_pretty(&out)?);
            Ok(())
        }
        Some("eval") => {
            let flags = parse_cli_flags(&args[2..])?;
            let expr = flags
                .positionals
                .first()
                .ok_or_else(|| anyhow!("Usage: solar-mcp eval <js> [--target <id>]"))?;
            let mut b = SolarBridge::connect().await?;
            let out = b.eval_js(expr, flags.target.as_deref()).await?;
            println!("{}", serde_json::to_string_pretty(&out)?);
            Ok(())
        }
        Some("screenshot") => {
            let flags = parse_cli_flags(&args[2..])?;
            let default_shot = std::env::temp_dir().join("solar-screenshot.png");
            let out_path = flags
                .positionals
                .first()
                .cloned()
                .unwrap_or_else(|| default_shot.to_string_lossy().into_owned());
            let mut b = SolarBridge::connect().await?;
            let (png, ms) = b.screenshot(Some(&out_path), flags.target.as_deref()).await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "path": out_path,
                    "bytes": png.len(),
                    "elapsed_ms": ms
                }))?
            );
            Ok(())
        }
        Some("scroll") => {
            let flags = parse_cli_flags(&args[2..])?;
            let mut b = SolarBridge::connect().await?;
            let out = b
                .scroll(
                    flags.selector.as_deref(),
                    flags.dx,
                    flags.dy.unwrap_or(500.0),
                    flags.to.as_deref(),
                    flags.target.as_deref(),
                )
                .await?;
            println!("{}", serde_json::to_string_pretty(&out)?);
            Ok(())
        }
        Some("select") => {
            let flags = parse_cli_flags(&args[2..])?;
            let value = flags
                .positionals
                .first()
                .ok_or_else(|| anyhow!("Usage: solar-mcp select <value_or_label> --selector <css> [--target <id>]"))?;
            let selector = flags
                .selector
                .as_deref()
                .ok_or_else(|| anyhow!("Usage: solar-mcp select <value_or_label> --selector <css> [--target <id>]"))?;
            let mut b = SolarBridge::connect().await?;
            let out = b
                .select_option(selector, value, flags.target.as_deref())
                .await?;
            println!("{}", serde_json::to_string_pretty(&out)?);
            Ok(())
        }
        Some("focus") => {
            let tid = args
                .get(2)
                .ok_or_else(|| anyhow!("Usage: solar-mcp focus <target_id>"))?;
            let mut b = SolarBridge::connect().await?;
            let out = b.activate_tab(tid).await?;
            println!("{}", serde_json::to_string_pretty(&out)?);
            Ok(())
        }
        Some("close") => {
            let tid = args
                .get(2)
                .ok_or_else(|| anyhow!("Usage: solar-mcp close <target_id>"))?;
            let mut b = SolarBridge::connect().await?;
            let out = b.close_tab(tid).await?;
            println!("{}", serde_json::to_string_pretty(&out)?);
            Ok(())
        }
        Some("run") => {
            let flags = parse_cli_flags(&args[2..])?;
            let spec_arg = flags
                .positionals
                .first()
                .ok_or_else(|| anyhow!("Usage: solar-mcp run <json_array_or_path> [--target <id>] [--snapshot] [--continue-on-error]"))?;
            let raw = if std::path::Path::new(spec_arg).is_file() {
                std::fs::read_to_string(spec_arg)?
            } else {
                spec_arg.clone()
            };
            let parsed: Value = serde_json::from_str(&raw)?;
            let steps = if let Some(arr) = parsed.as_array() {
                arr.clone()
            } else if let Some(arr) = parsed.get("steps").and_then(Value::as_array) {
                arr.clone()
            } else {
                return Err(anyhow!("`solar-mcp run` expects a JSON array of steps or an object with a `steps` array"));
            };
            let mut b = SolarBridge::connect().await?;
            let out = b
                .run_steps(
                    &steps,
                    !flags.continue_on_error,
                    flags.snapshot,
                    flags.target.as_deref(),
                )
                .await?;
            let ok = out.get("ok").and_then(Value::as_bool).unwrap_or(false);
            println!("{}", serde_json::to_string_pretty(&out)?);
            if !ok {
                std::process::exit(1);
            }
            Ok(())
        }
        Some("test") => {
            let suite_path = args
                .get(2)
                .ok_or_else(|| anyhow!("Usage: solar-mcp test <suite.json>"))?;
            run_ui_test_suite(suite_path).await
        }
        Some("--help" | "-h" | "help") => {
            println!(
                "solar-mcp v{SERVER_VERSION} — Native MCP server & fast browser CLI for Solar Browser\n\n\
                 Usage:\n  \
                   solar-mcp [serve]                                      Run MCP JSON-RPC 2.0 server over stdio\n  \
                   solar-mcp status                                       Print live Solar CDP status & tabs\n  \
                   solar-mcp tabs                                         List open Solar tabs\n  \
                   solar-mcp open <url>                                   Open a new Solar tab via control API\n  \
                   solar-mcp focus <target_id>                            Activate/focus an open Solar tab\n  \
                   solar-mcp close <target_id>                            Close an open Solar tab\n  \
                   solar-mcp navigate <url> [--target <id>]               Navigate active or target tab\n  \
                   solar-mcp snapshot [url] [--target <id>] [--max <n>]   Structured interactive DOM snapshot\n  \
                   solar-mcp click [--selector <css>|--text <t>|--index <n>|--xy x,y] Click element (--target <id>)\n  \
                   solar-mcp type <text> [--selector <css>] [--clear] [--submit]\n  \
                   solar-mcp key <KeyName> [--modifiers <n>]              Send keyboard key press\n  \
                   solar-mcp scroll [--selector <css>] [--dy <px>] [--dx <px>] [--to top|bottom] [--target <id>]\n  \
                   solar-mcp select <value_or_label> --selector <css> [--target <id>]\n  \
                   solar-mcp wait [--selector <css>] [--text <t>] [--url <s>] [--timeout <ms>]\n  \
                   solar-mcp eval <js> [--target <id>]                    Evaluate JS and print JSON result\n  \
                   solar-mcp screenshot [out.png] [--target <id>]         Capture PNG screenshot of tab\n  \
                   solar-mcp run <json_array_or_path> [--target <id>] [--snapshot] [--continue-on-error]\n  \
                   solar-mcp test <suite.json>                            Run declarative fast UI test suite"
            );
            Ok(())
        }
        Some(other) => Err(anyhow!("Unknown subcommand `{other}`. Run `solar-mcp --help`.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_manifest_exposes_all_seventeen_tools() {
        let tools = mcp_tools_manifest();
        let arr = tools.as_array().unwrap();
        assert_eq!(arr.len(), 17);
        let names: Vec<&str> = arr.iter().map(|t| t["name"].as_str().unwrap()).collect();
        for expected in [
            "solar_status",
            "solar_snapshot",
            "solar_assert_ui",
            "solar_press_key",
            "solar_scroll",
            "solar_select",
            "solar_activate_tab",
            "solar_close_tab",
            "solar_run_steps",
        ] {
            assert!(names.contains(&expected), "missing tool {expected}");
        }
    }

    #[test]
    fn derives_http_base_from_ws_url() {
        let http = ws_to_http_base("ws://127.0.0.1:51236/devtools/browser/abc").unwrap();
        assert_eq!(http, "http://127.0.0.1:51236");
    }

    #[test]
    fn parses_ui_test_suite_schema() {
        let raw = r#"{
            "name": "Smoke",
            "open_new_tab": true,
            "steps": [
                { "action": "navigate", "url": "https://example.com" },
                { "action": "assert", "title_contains": "Example", "text_visible": ["Example Domain"] }
            ]
        }"#;
        let suite: UiTestSuite = serde_json::from_str(raw).unwrap();
        assert_eq!(suite.name, "Smoke");
        assert!(suite.open_new_tab);
        assert_eq!(suite.steps.len(), 2);
    }

    #[test]
    fn parses_direct_cli_flags() {
        let args: Vec<String> = [
            "hello",
            "--selector",
            "#q",
            "--clear",
            "--submit",
            "--target",
            "T1",
            "--xy",
            "12.5,34",
            "--max",
            "80",
            "--timeout",
            "2500",
            "--dx",
            "10",
            "--dy",
            "320",
            "--to",
            "bottom",
            "--index",
            "3",
            "--snapshot",
            "--continue-on-error",
            "--json",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let parsed = parse_cli_flags(&args).unwrap();
        assert_eq!(parsed.positionals, vec!["hello"]);
        assert_eq!(parsed.selector.as_deref(), Some("#q"));
        assert_eq!(parsed.target.as_deref(), Some("T1"));
        assert_eq!(parsed.xy, Some((12.5, 34.0)));
        assert_eq!(parsed.dx, 10.0);
        assert_eq!(parsed.dy, Some(320.0));
        assert_eq!(parsed.to.as_deref(), Some("bottom"));
        assert_eq!(parsed.index, Some(3));
        assert_eq!(parsed.max, Some(80));
        assert_eq!(parsed.timeout_ms, Some(2500));
        assert!(parsed.clear);
        assert!(parsed.submit);
        assert!(parsed.snapshot);
        assert!(parsed.continue_on_error);
    }

    #[test]
    fn resolves_control_url_from_env_or_matching_runtime() {
        let disc = RuntimeDiscovery {
            cdp_ws_url: Some("ws://127.0.0.1:63822/devtools/browser/a".into()),
            cdp_http_url: Some("http://127.0.0.1:63822".into()),
            control_http_url: Some("http://127.0.0.1:63823".into()),
            control_token: Some("secret-tok-123".into()),
            debug_port: Some(63822),
            host_pid: Some(1),
            app_pid: Some(1),
            browser_version: None,
        };
        assert_eq!(
            resolve_control_url_from_discovery("http://127.0.0.1:63822", Some("http://127.0.0.1:9999"), Some(&disc)).as_deref(),
            Some("http://127.0.0.1:9999")
        );
        assert_eq!(
            resolve_control_url_from_discovery("http://127.0.0.1:63822", None, Some(&disc)).as_deref(),
            Some("http://127.0.0.1:63823")
        );
        assert!(resolve_control_url_from_discovery("http://127.0.0.1:77777", None, Some(&disc)).is_none());
        assert_eq!(
            resolve_control_token_from_discovery("http://127.0.0.1:63822", Some("override-tok"), Some(&disc)).as_deref(),
            Some("override-tok")
        );
        assert_eq!(
            resolve_control_token_from_discovery("http://127.0.0.1:63822", None, Some(&disc)).as_deref(),
            Some("secret-tok-123")
        );
        assert!(resolve_control_token_from_discovery("http://127.0.0.1:77777", None, Some(&disc)).is_none());
    }
}
