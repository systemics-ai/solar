use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use serde_json::Value;
use solar_cdp::{CdpClient, KeyEventType, MouseButtonKind, MouseEventType};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{RwLock, broadcast, mpsc, watch};
use tokio::task::AbortHandle;
use tracing::{debug, info, warn};

use crate::chromium::{ChromiumConfig, ChromiumHost, EngineError};
use crate::frame::ViewportFrame;
use crate::tabs::{
    InteractiveElement, PageContext, PageLink, TabId, TabInfo, TabLifecycle,
    normalize_omnibox_input,
};

#[derive(Debug, Clone)]
pub enum DownloadEvent {
    Started {
        guid: String,
        url: String,
        suggested_filename: String,
    },
    Progress {
        guid: String,
        total_bytes: u64,
        received_bytes: u64,
        state: String,
    },
}

#[derive(Debug, Clone)]
pub enum NativeCommand {
    NavigateActive(String),
    OpenTab {
        tab_id: TabId,
        url: String,
        activate: bool,
    },
    CloseTab(TabId),
    SwitchTab(TabId),
    GoBack,
    GoForward,
    Reload,
    FindInPage {
        query: String,
        backwards: bool,
    },
    CloseFindBar,
    RunAgent {
        prompt: String,
        harness: Option<String>,
    },
    RunWorkflow(String),
    RateLastAgent {
        up: bool,
        reason: Option<String>,
        export_dpo: bool,
    },
}

#[derive(Debug, Clone)]
pub struct EngineStatus {
    pub connected: bool,
    pub browser_version: String,
    pub cdp_ws_url: Option<String>,
    pub debug_port: Option<u16>,
    pub control_http_url: Option<String>,
    pub control_token: Option<String>,
    pub host_pid: Option<u32>,
    pub profile_dir: String,
    pub error: Option<String>,
    pub frames_rendered: u64,
    pub crash_recoveries: u32,
}

struct EngineInner {
    host: Option<ChromiumHost>,
    native_mode: bool,
    native_cmd_tx: Option<mpsc::UnboundedSender<NativeCommand>>,
    control_server_abort: Option<AbortHandle>,
    control_token: String,
    lazy_cdp_client: Option<CdpClient>,
    cached_native_session: Option<(String, String)>,
    last_config: ChromiumConfig,
    tabs: Vec<TabInfo>,
    active_tab: Option<TabId>,
    viewport_size: (u32, u32),
    viewport_scale: f64,
    prefer_dark: bool,
    screencast_session: Option<String>,
    status: EngineStatus,
}

/// High-level browser engine coordinating the out-of-process Chromium host,
/// lazy multi-tab sessions, live BGRA frame streaming, and CDP input/DOM bridges.
#[derive(Clone)]
pub struct BrowserEngine {
    inner: Arc<RwLock<EngineInner>>,
    frame_tx: Arc<watch::Sender<Option<Arc<ViewportFrame>>>>,
    download_tx: broadcast::Sender<DownloadEvent>,
    agent_status: Arc<std::sync::Mutex<Value>>,
    frame_seq: Arc<AtomicU64>,
    published_frame_seq: Arc<AtomicU64>,
    settle_gen: Arc<AtomicU64>,
}

impl BrowserEngine {
    /// Create a disconnected engine with an initial Start Page tab so the GPUI shell renders
    /// instantaneously on frame 0 while Chromium boots asynchronously in the background.
    pub fn new_uninitialized() -> Self {
        let first_tab = TabInfo {
            id: TabId::new(),
            title: "Start Page".into(),
            url: "solar://newtab".into(),
            is_loading: false,
            lifecycle: TabLifecycle::Active,
            target_id: None,
            session_id: None,
            last_active_at: Utc::now(),
            pinned: false,
            muted: false,
            color: None,
            group_id: None,
        };
        let active_id = first_tab.id;
        let (frame_tx, _) = watch::channel(None);
        let (download_tx, _) = broadcast::channel(64);
        let control_token = generate_control_token();

        Self {
            inner: Arc::new(RwLock::new(EngineInner {
                host: None,
                native_mode: false,
                native_cmd_tx: None,
                control_server_abort: None,
                control_token,
                lazy_cdp_client: None,
                cached_native_session: None,
                last_config: ChromiumConfig::default(),
                tabs: vec![first_tab],
                active_tab: Some(active_id),
                viewport_size: (1180, 780),
                viewport_scale: 2.0,
                prefer_dark: true,
                screencast_session: None,
                status: EngineStatus {
                    connected: false,
                    browser_version: "Booting Chromium Host…".into(),
                    cdp_ws_url: None,
                    debug_port: None,
                    control_http_url: None,
                    control_token: None,
                    host_pid: None,
                    profile_dir: String::new(),
                    error: None,
                    frames_rendered: 0,
                    crash_recoveries: 0,
                },
            })),
            frame_tx: Arc::new(frame_tx),
            download_tx,
            agent_status: Arc::new(std::sync::Mutex::new(serde_json::json!({ "running": false }))),
            frame_seq: Arc::new(AtomicU64::new(0)),
            published_frame_seq: Arc::new(AtomicU64::new(0)),
            settle_gen: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn subscribe_frames(&self) -> watch::Receiver<Option<Arc<ViewportFrame>>> {
        self.frame_tx.subscribe()
    }

    pub fn subscribe_downloads(&self) -> broadcast::Receiver<DownloadEvent> {
        self.download_tx.subscribe()
    }

    pub fn emit_download_event(&self, event: DownloadEvent) {
        let _ = self.download_tx.send(event);
    }

    /// Register the main-thread UI command receiver used to route `solar-agent` and
    /// `solar-mcp` tab/navigation/find calls into the native CEF browser shell.
    pub async fn register_native_command_sink(&self) -> mpsc::UnboundedReceiver<NativeCommand> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.inner.write().await.native_cmd_tx = Some(tx);
        rx
    }

    /// Attach an in-process native CEF host without spawning headless Chrome or opening
    /// a persistent CDP WebSocket session. Starts a loopback HTTP control server and polls
    /// `/json/version` via HTTP solely to populate `runtime.json` for `solar-mcp` and agents.
    pub async fn attach_native_cef_host(
        &self,
        debug_port: u16,
        browser_version: String,
        profile_dir: std::path::PathBuf,
    ) {
        let token = self.inner.read().await.control_token.clone();
        let (control_url, abort_handle) = self.start_control_server(debug_port, token.clone()).await;
        let status = EngineStatus {
            connected: true,
            browser_version,
            cdp_ws_url: None,
            debug_port: Some(debug_port),
            control_http_url: control_url.clone(),
            control_token: Some(token),
            host_pid: Some(std::process::id()),
            profile_dir: profile_dir.display().to_string(),
            error: None,
            frames_rendered: self.frames_rendered(),
            crash_recoveries: 0,
        };
        {
            let mut guard = self.inner.write().await;
            if let Some(prev) = guard.control_server_abort.take() {
                prev.abort();
            }
            guard.host = None;
            guard.native_mode = true;
            guard.lazy_cdp_client = None;
            guard.cached_native_session = None;
            guard.control_server_abort = abort_handle;
            guard.status = status.clone();
        }
        write_runtime_discovery_file(&status);

        if debug_port > 0 {
            let engine = self.clone();
            tokio::spawn(async move {
                match CdpClient::discover_ws_url(debug_port, std::time::Duration::from_secs(10)).await
                {
                    Ok(info) => {
                        let updated = {
                            let mut guard = engine.inner.write().await;
                            if !guard.native_mode {
                                return;
                            }
                            guard.status.cdp_ws_url = Some(info.web_socket_debugger_url);
                            if let Some(ver) = info.browser
                                && !ver.trim().is_empty()
                            {
                                guard.status.browser_version = ver;
                            }
                            guard.status.clone()
                        };
                        write_runtime_discovery_file(&updated);
                        info!(
                            port = debug_port,
                            control = ?updated.control_http_url,
                            version = %updated.browser_version,
                            "Published native CEF runtime discovery endpoint"
                        );
                    }
                    Err(err) => {
                        warn!(
                            port = debug_port,
                            "Native CEF HTTP DevTools endpoint did not become ready: {err}"
                        );
                    }
                }
            });
        }
    }

    /// Create an isolated native CEF engine handle for a detached browser window so it does
    /// not share `tabs`, `active_tab`, or `native_cmd_tx` with the primary window.
    pub async fn new_detached_native(
        debug_port: u16,
        browser_version: String,
        profile_dir: std::path::PathBuf,
    ) -> Self {
        let engine = Self::new_uninitialized();
        let status = EngineStatus {
            connected: true,
            browser_version,
            cdp_ws_url: None,
            debug_port: Some(debug_port),
            control_http_url: None,
            control_token: None,
            host_pid: Some(std::process::id()),
            profile_dir: profile_dir.display().to_string(),
            error: None,
            frames_rendered: 0,
            crash_recoveries: 0,
        };
        {
            let mut guard = engine.inner.write().await;
            guard.native_mode = true;
            guard.status = status;
        }
        if debug_port > 0 {
            let eng = engine.clone();
            tokio::spawn(async move {
                if let Ok(info) =
                    CdpClient::discover_ws_url(debug_port, std::time::Duration::from_secs(10)).await
                {
                    let mut guard = eng.inner.write().await;
                    if guard.native_mode {
                        guard.status.cdp_ws_url = Some(info.web_socket_debugger_url);
                        if let Some(ver) = info.browser
                            && !ver.trim().is_empty()
                        {
                            guard.status.browser_version = ver;
                        }
                    }
                }
            });
        }
        engine
    }

    async fn start_control_server(
        &self,
        debug_port: u16,
        expected_token: String,
    ) -> (Option<String>, Option<AbortHandle>) {
        let Ok(listener) = TcpListener::bind("127.0.0.1:0").await else {
            warn!("Failed to bind Solar loopback control server");
            return (None, None);
        };
        let Ok(addr) = listener.local_addr() else {
            return (None, None);
        };
        let url = format!("http://127.0.0.1:{}", addr.port());
        let engine = self.clone();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let eng = engine.clone();
                let tok = expected_token.clone();
                tokio::spawn(async move {
                    let _ = handle_control_connection(stream, eng, debug_port, &tok).await;
                });
            }
        });
        (Some(url), Some(handle.abort_handle()))
    }

    /// Synchronize tab metadata from the native CEF tab manager so `solar-agent` tools
    /// observe accurate tab IDs, titles, and URLs without polling CDP.
    pub async fn sync_native_tabs(&self, tabs: Vec<TabInfo>, active: Option<TabId>) {
        let mut guard = self.inner.write().await;
        guard.tabs = tabs;
        guard.active_tab = active;
    }

    pub async fn is_native_mode(&self) -> bool {
        self.inner.read().await.native_mode
    }

    /// Tear down native CEF discovery state and stop the loopback control server.
    pub async fn shutdown_native(&self) {
        {
            let mut guard = self.inner.write().await;
            if let Some(abort) = guard.control_server_abort.take() {
                abort.abort();
            }
            guard.native_cmd_tx = None;
            guard.native_mode = false;
            guard.lazy_cdp_client = None;
            guard.cached_native_session = None;
            guard.screencast_session = None;
            guard.status.connected = false;
            guard.status.control_http_url = None;
            guard.status.host_pid = None;
        }
        remove_runtime_discovery_file();
    }

    pub async fn restart_host(&self) -> Result<EngineStatus, EngineError> {
        let config = self.inner.read().await.last_config.clone();
        self.shutdown().await;
        {
            let mut guard = self.inner.write().await;
            for tab in &mut guard.tabs {
                tab.target_id = None;
                tab.session_id = None;
            }
        }
        self.boot(config).await
    }

    pub fn frames_rendered(&self) -> u64 {
        self.frame_seq.load(Ordering::Relaxed)
    }

    pub async fn status(&self) -> EngineStatus {
        let mut status = self.inner.read().await.status.clone();
        status.frames_rendered = self.frames_rendered();
        status
    }

    pub async fn cdp_ws_url(&self) -> Option<String> {
        self.inner.read().await.status.cdp_ws_url.clone()
    }

    pub async fn control_http_url(&self) -> Option<String> {
        self.status().await.control_http_url
    }

    pub async fn control_token(&self) -> Option<String> {
        self.inner.read().await.status.control_token.clone()
    }

    pub fn sync_agent_status(&self, status: Value) {
        if let Ok(mut guard) = self.agent_status.lock() {
            *guard = status;
        }
    }

    pub fn agent_status(&self) -> Value {
        self.agent_status
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| serde_json::json!({ "running": false }))
    }

    /// Gracefully terminate the out-of-process Chromium host so profile locks are released.
    pub async fn shutdown(&self) {
        let host = {
            let mut guard = self.inner.write().await;
            guard.screencast_session = None;
            guard.lazy_cdp_client = None;
            guard.cached_native_session = None;
            guard.native_mode = false;
            guard.status.connected = false;
            guard.status.host_pid = None;
            guard.host.take()
        };
        if let Some(mut host) = host {
            host.shutdown();
        }
        remove_runtime_discovery_file();
    }

    /// Check if the Chromium host process is still alive; if it crashed, relaunch it and
    /// restore the active tab (`HostCrashRecovery`).
    pub async fn check_host_health_and_recover(&self) -> bool {
        let (crashed, config, active_url, active_id) = {
            let mut guard = self.inner.write().await;
            if guard.native_mode {
                return true;
            }
            let Some(host) = guard.host.as_mut() else {
                return false;
            };
            if host.is_alive() {
                return true;
            }
            let exit = host.last_exit_status();
            warn!(?exit, "Chromium host process exited unexpectedly; starting crash recovery");
            guard.host = None;
            guard.screencast_session = None;
            guard.status.connected = false;
            guard.status.host_pid = None;
            guard.status.browser_version = "Recovering host…".into();
            guard.status.error = Some(format!("Chromium host exited ({exit:?}); recovering"));
            let active_id = guard.active_tab;
            for tab in &mut guard.tabs {
                tab.target_id = None;
                tab.session_id = None;
                if Some(tab.id) != active_id {
                    tab.lifecycle = TabLifecycle::Hibernated;
                }
            }
            let active_url = active_id.and_then(|id| {
                guard
                    .tabs
                    .iter()
                    .find(|t| t.id == id)
                    .map(|t| t.url.clone())
            });
            (true, guard.last_config.clone(), active_url, active_id)
        };

        if !crashed {
            return true;
        }

        if self.boot(config).await.is_ok() {
            {
                let mut guard = self.inner.write().await;
                guard.status.crash_recoveries += 1;
            }
            if let (Some(tab_id), Some(url)) = (active_id, active_url)
                && url != "solar://newtab"
            {
                let _ = self.ensure_tab_materialized_and_navigate(tab_id, &url).await;
            }
            return true;
        }
        false
    }

    /// Boot the out-of-process Chromium host and attach the background screencast event loop.
    pub async fn boot(&self, config: ChromiumConfig) -> Result<EngineStatus, EngineError> {
        {
            self.inner.write().await.last_config = config.clone();
        }
        match ChromiumHost::launch(config).await {
            Ok(host) => {
                let client = host.client().clone();
                let prev_recoveries = self.inner.read().await.status.crash_recoveries;
                let status = EngineStatus {
                    connected: true,
                    browser_version: host.browser_version().to_owned(),
                    cdp_ws_url: Some(host.ws_url().to_owned()),
                    debug_port: Some(host.port()),
                    control_http_url: None,
                    control_token: None,
                    host_pid: Some(host.pid()),
                    profile_dir: host.profile_dir().display().to_string(),
                    error: None,
                    frames_rendered: self.frames_rendered(),
                    crash_recoveries: prev_recoveries,
                };
                {
                    let mut guard = self.inner.write().await;
                    guard.host = Some(host);
                    guard.status = status.clone();
                }
                let dl_dir = dirs::download_dir()
                    .unwrap_or_else(std::env::temp_dir)
                    .to_string_lossy()
                    .to_string();
                let _ = client.browser_set_download_behavior(&dl_dir).await;
                write_runtime_discovery_file(&status);
                self.spawn_cdp_event_pump(client);

                // If a tab already queued navigation before Chrome finished booting, materialize it now.
                let pending_active = {
                    let guard = self.inner.read().await;
                    guard.active_tab.and_then(|aid| {
                        guard
                            .tabs
                            .iter()
                            .find(|t| t.id == aid && t.url != "solar://newtab" && t.session_id.is_none())
                            .map(|t| (t.id, t.url.clone()))
                    })
                };
                if let Some((tab_id, url)) = pending_active {
                    if let Err(err) = self.ensure_tab_materialized_and_navigate(tab_id, &url).await {
                        warn!("Deferred initial navigation failed: {err}");
                    }
                }

                Ok(status)
            }
            Err(err) => {
                let msg = err.to_string();
                warn!("Failed to boot Chromium host: {msg}");
                let mut guard = self.inner.write().await;
                guard.status.connected = false;
                guard.status.browser_version = "Offline".into();
                guard.status.error = Some(msg);
                Err(err)
            }
        }
    }

    fn spawn_cdp_event_pump(&self, client: CdpClient) {
        let engine = self.clone();
        let mut rx = client.subscribe();
        tokio::spawn(async move {
            while let Ok(event) = rx.recv().await {
                match event.method.as_str() {
                    "Page.screencastFrame" => {
                        let Some(session_id) = event.session_id.clone() else {
                            continue;
                        };
                        let frame_session_id = event
                            .params
                            .get("sessionId")
                            .and_then(Value::as_i64)
                            .unwrap_or(0);
                        let data = event
                            .params
                            .get("data")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();

                        // Acknowledge immediately so Chromium keeps pacing frames smoothly
                        let ack_client = client.clone();
                        let ack_session = session_id.clone();
                        tokio::spawn(async move {
                            let _ = ack_client
                                .page_screencast_ack(&ack_session, frame_session_id)
                                .await;
                        });

                        // Only publish if this frame belongs to the currently active tab
                        let is_active = {
                            let guard = engine.inner.read().await;
                            guard.screencast_session.as_deref() == Some(session_id.as_str())
                        };
                        if !is_active || data.is_empty() {
                            continue;
                        }

                        let seq = engine.frame_seq.fetch_add(1, Ordering::Relaxed) + 1;
                        let frame_tx = Arc::clone(&engine.frame_tx);
                        let published_seq = Arc::clone(&engine.published_frame_seq);
                        tokio::task::spawn_blocking(move || {
                            match ViewportFrame::decode_base64_to_bgra(&data, seq) {
                                Ok(frame) => {
                                    if !try_claim_frame_seq(&published_seq, seq) {
                                        return;
                                    }
                                    if seq == 1 || seq % 120 == 0 {
                                        info!(
                                            seq,
                                            width = frame.width,
                                            height = frame.height,
                                            "Published CDP screencast frame"
                                        );
                                    }
                                    let _ = frame_tx.send(Some(Arc::new(frame)));
                                }
                                Err(err) => {
                                    warn!(seq, "Failed to decode screencast frame: {err}");
                                }
                            }
                        });

                        // Debounced lossless PNG settle frame (~200ms after last screencast tick)
                        // so resting/readable pages are always pixel-perfect Retina PNG.
                        let settle_id = engine.settle_gen.fetch_add(1, Ordering::AcqRel) + 1;
                        let eng_settle = engine.clone();
                        let settle_client = client.clone();
                        let settle_sid = session_id.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                            if eng_settle.settle_gen.load(Ordering::Acquire) == settle_id {
                                eng_settle
                                    .push_snapshot_frame(&settle_client, &settle_sid)
                                    .await;
                            }
                        });
                    }
                    "Page.frameNavigated" => {
                        if let Some(session_id) = event.session_id
                            && let Some(frame) = event.params.get("frame")
                            && frame.get("parentId").is_none()
                            && let Some(url) = frame.get("url").and_then(Value::as_str)
                        {
                            if url == "about:blank" {
                                continue;
                            }
                            let mut guard = engine.inner.write().await;
                            if let Some(tab) = guard
                                .tabs
                                .iter_mut()
                                .find(|t| t.session_id.as_deref() == Some(session_id.as_str()))
                            {
                                tab.url = url.to_owned();
                            }
                        }
                    }
                    "Page.loadEventFired" => {
                        if let Some(session_id) = event.session_id {
                            let title = client
                                .runtime_evaluate(&session_id, "document.title")
                                .await
                                .ok()
                                .and_then(|v| v.as_str().map(ToOwned::to_owned));
                            let is_active = {
                                let mut guard = engine.inner.write().await;
                                if let Some(tab) = guard
                                    .tabs
                                    .iter_mut()
                                    .find(|t| t.session_id.as_deref() == Some(session_id.as_str()))
                                {
                                    tab.is_loading = false;
                                    if let Some(t) = title
                                        && !t.trim().is_empty()
                                    {
                                        tab.title = t;
                                    }
                                }
                                guard.screencast_session.as_deref() == Some(session_id.as_str())
                            };
                            // Guarantee at least one crisp painted frame on load completion
                            // even for static pages where Chromium doesn't emit another compositor tick.
                            if is_active {
                                let eng_snap = engine.clone();
                                let snap_client = client.clone();
                                let snap_sid = session_id.clone();
                                tokio::spawn(async move {
                                    eng_snap.push_snapshot_frame(&snap_client, &snap_sid).await;
                                });
                            }
                        }
                    }
                    "Browser.downloadWillBegin" => {
                        let guid = event
                            .params
                            .get("guid")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let url = event
                            .params
                            .get("url")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let suggested_filename = event
                            .params
                            .get("suggestedFilename")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        if !guid.is_empty() {
                            let _ = engine.download_tx.send(DownloadEvent::Started {
                                guid,
                                url,
                                suggested_filename,
                            });
                        }
                    }
                    "Browser.downloadProgress" => {
                        let guid = event
                            .params
                            .get("guid")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let total_bytes = event
                            .params
                            .get("totalBytes")
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0)
                            .max(0.0) as u64;
                        let received_bytes = event
                            .params
                            .get("receivedBytes")
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0)
                            .max(0.0) as u64;
                        let state = event
                            .params
                            .get("state")
                            .and_then(Value::as_str)
                            .unwrap_or("inProgress")
                            .to_owned();
                        if !guid.is_empty() {
                            let _ = engine.download_tx.send(DownloadEvent::Progress {
                                guid,
                                total_bytes,
                                received_bytes,
                                state,
                            });
                        }
                    }
                    _ => {}
                }
            }
        });
    }

    async fn push_snapshot_frame(&self, client: &CdpClient, session_id: &str) {
        let Ok(bytes) = client.page_capture_screenshot_png(session_id).await else {
            return;
        };
        let is_still_active = {
            let guard = self.inner.read().await;
            guard.screencast_session.as_deref() == Some(session_id)
        };
        if !is_still_active || bytes.is_empty() {
            return;
        }
        let seq = self.frame_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let frame_tx = Arc::clone(&self.frame_tx);
        let published_seq = Arc::clone(&self.published_frame_seq);
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(frame) = ViewportFrame::decode_bytes_to_bgra(&bytes, seq) {
                if !try_claim_frame_seq(&published_seq, seq) {
                    return;
                }
                debug!(
                    seq,
                    width = frame.width,
                    height = frame.height,
                    "Published lossless PNG snapshot frame"
                );
                let _ = frame_tx.send(Some(Arc::new(frame)));
            }
        })
        .await;
    }

    async fn sync_target_window_bounds(&self, client: &CdpClient, target_id: &str, w: u32, h: u32) {
        if let Ok(win_id) = client.browser_get_window_for_target(target_id).await {
            let _ = client.browser_set_window_bounds(win_id, w, h).await;
        }
    }

    async fn client(&self) -> Result<CdpClient, EngineError> {
        self.inner
            .read()
            .await
            .host
            .as_ref()
            .map(|h| h.client().clone())
            .ok_or(EngineError::NotConnected)
    }

    pub async fn tabs(&self) -> (Vec<TabInfo>, Option<TabId>) {
        let guard = self.inner.read().await;
        (guard.tabs.clone(), guard.active_tab)
    }

    pub async fn active_tab(&self) -> Option<TabInfo> {
        let guard = self.inner.read().await;
        let active_id = guard.active_tab?;
        guard.tabs.iter().find(|t| t.id == active_id).cloned()
    }

    pub async fn open_tab(&self, raw_url: &str, activate: bool) -> Result<TabInfo, EngineError> {
        let url = normalize_omnibox_input(raw_url);
        let tab = TabInfo {
            id: TabId::new(),
            title: if url == "solar://newtab" {
                "Start Page".into()
            } else {
                url.clone()
            },
            url: url.clone(),
            is_loading: url != "solar://newtab",
            lifecycle: if activate {
                TabLifecycle::Active
            } else {
                TabLifecycle::Hibernated
            },
            target_id: None,
            session_id: None,
            last_active_at: Utc::now(),
            pinned: false,
            muted: false,
            color: None,
            group_id: None,
        };
        let tab_id = tab.id;

        let (native_mode, native_tx) = {
            let mut guard = self.inner.write().await;
            if activate {
                for existing in &mut guard.tabs {
                    if existing.lifecycle == TabLifecycle::Active {
                        existing.lifecycle = TabLifecycle::Background;
                    }
                }
                guard.active_tab = Some(tab_id);
            }
            guard.tabs.push(tab);
            (guard.native_mode, guard.native_cmd_tx.clone())
        };

        if native_mode {
            if let Some(tx) = native_tx {
                let _ = tx.send(NativeCommand::OpenTab {
                    tab_id,
                    url,
                    activate,
                });
            }
        } else if activate {
            if url == "solar://newtab" {
                self.stop_active_screencast().await;
                let _ = self.frame_tx.send(None);
            } else if let Err(err) = self.ensure_tab_materialized_and_navigate(tab_id, &url).await {
                warn!("Tab navigation deferred/failed: {err}");
            }
        }

        let guard = self.inner.read().await;
        guard
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .cloned()
            .ok_or_else(|| EngineError::TabNotFound(tab_id.to_string()))
    }

    pub async fn close_tab(&self, tab_id: TabId) -> Result<(), EngineError> {
        let (native_mode, native_tx, target_to_close, next_active) = {
            let mut guard = self.inner.write().await;
            let idx = guard
                .tabs
                .iter()
                .position(|t| t.id == tab_id)
                .ok_or_else(|| EngineError::TabNotFound(tab_id.to_string()))?;
            let removed = guard.tabs.remove(idx);

            let next = if guard.tabs.is_empty() {
                let fallback = TabInfo {
                    id: TabId::new(),
                    title: "Start Page".into(),
                    url: "solar://newtab".into(),
                    is_loading: false,
                    lifecycle: TabLifecycle::Active,
                    target_id: None,
                    session_id: None,
                    last_active_at: Utc::now(),
                    pinned: false,
                    muted: false,
                    color: None,
                    group_id: None,
                };
                let fid = fallback.id;
                guard.tabs.push(fallback);
                guard.active_tab = Some(fid);
                Some(fid)
            } else if guard.active_tab == Some(tab_id) {
                let next_idx = idx.min(guard.tabs.len() - 1);
                let nid = guard.tabs[next_idx].id;
                guard.active_tab = Some(nid);
                Some(nid)
            } else {
                None
            };
            (
                guard.native_mode,
                guard.native_cmd_tx.clone(),
                removed.target_id,
                next,
            )
        };

        if native_mode {
            if let Some(tx) = native_tx {
                let _ = tx.send(NativeCommand::CloseTab(tab_id));
            }
            return Ok(());
        }

        if let (Some(tid), Ok(client)) = (target_to_close, self.client().await) {
            let _ = client.close_target(&tid).await;
        }
        if let Some(next_id) = next_active {
            let _ = self.switch_tab(next_id).await;
        }
        Ok(())
    }

    pub async fn switch_tab(&self, tab_id: TabId) -> Result<TabInfo, EngineError> {
        let (native_mode, native_tx, url_and_session) = {
            let mut guard = self.inner.write().await;
            let mut found = None;
            for tab in &mut guard.tabs {
                if tab.id == tab_id {
                    tab.lifecycle = TabLifecycle::Active;
                    tab.last_active_at = Utc::now();
                    found = Some((tab.url.clone(), tab.session_id.clone(), tab.target_id.clone()));
                } else if tab.lifecycle == TabLifecycle::Active {
                    tab.lifecycle = TabLifecycle::Background;
                }
            }
            guard.active_tab = Some(tab_id);
            let f = found.ok_or_else(|| EngineError::TabNotFound(tab_id.to_string()))?;
            (guard.native_mode, guard.native_cmd_tx.clone(), f)
        };

        if native_mode {
            if let Some(tx) = native_tx {
                let _ = tx.send(NativeCommand::SwitchTab(tab_id));
            }
            return self
                .active_tab()
                .await
                .ok_or_else(|| EngineError::TabNotFound(tab_id.to_string()));
        }

        self.stop_active_screencast().await;

        let (url, session_id, target_id) = url_and_session;
        if url == "solar://newtab" {
            let _ = self.frame_tx.send(None);
        } else if let Some(sid) = session_id {
            if let Ok(client) = self.client().await {
                if let Some(tid) = target_id {
                    let _ = client.activate_target(&tid).await;
                }
                let _ = self.start_screencast_for_session(&client, &sid).await;
                self.push_snapshot_frame(&client, &sid).await;
            }
        } else {
            let _ = self.ensure_tab_materialized_and_navigate(tab_id, &url).await;
        }

        self.active_tab()
            .await
            .ok_or_else(|| EngineError::TabNotFound(tab_id.to_string()))
    }

    /// Hibernate background tabs to reclaim Chromium renderer memory while keeping URL/title intact.
    pub async fn hibernate_background_tabs(&self) -> usize {
        let targets_to_close: Vec<(TabId, String)> = {
            let mut guard = self.inner.write().await;
            let active = guard.active_tab;
            let mut list = Vec::new();
            for tab in &mut guard.tabs {
                if Some(tab.id) != active && !tab.pinned && tab.target_id.is_some() {
                    if let Some(tid) = tab.target_id.take() {
                        tab.session_id = None;
                        tab.lifecycle = TabLifecycle::Hibernated;
                        list.push((tab.id, tid));
                    }
                }
            }
            list
        };

        if let Ok(client) = self.client().await {
            for (_, tid) in &targets_to_close {
                let _ = client.close_target(tid).await;
            }
        }
        info!(count = targets_to_close.len(), "Hibernated background tabs");
        targets_to_close.len()
    }

    pub async fn navigate_active(&self, raw_input: &str) -> Result<String, EngineError> {
        let url = normalize_omnibox_input(raw_input);
        let (native_mode, native_tx, tab_id) = {
            let guard = self.inner.read().await;
            let tid = guard
                .active_tab
                .ok_or_else(|| EngineError::TabNotFound("no active tab".into()))?;
            (guard.native_mode, guard.native_cmd_tx.clone(), tid)
        };

        if native_mode {
            {
                let mut guard = self.inner.write().await;
                if let Some(tab) = guard.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.url = url.clone();
                    tab.title = if url == "solar://newtab" {
                        "Start Page".into()
                    } else {
                        url_display_host(&url)
                    };
                    tab.is_loading = url != "solar://newtab";
                }
            }
            if let Some(tx) = native_tx {
                let _ = tx.send(NativeCommand::NavigateActive(url.clone()));
            }
            return Ok(url);
        }

        if url == "solar://newtab" {
            self.stop_active_screencast().await;
            let mut guard = self.inner.write().await;
            if let Some(tab) = guard.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.url = url.clone();
                tab.title = "Start Page".into();
                tab.is_loading = false;
            }
            let _ = self.frame_tx.send(None);
            return Ok(url);
        }

        {
            let mut guard = self.inner.write().await;
            if let Some(tab) = guard.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.url = url.clone();
                tab.title = url_display_host(&url);
                tab.is_loading = true;
            }
        }

        self.ensure_tab_materialized_and_navigate(tab_id, &url)
            .await?;
        Ok(url)
    }

    async fn ensure_tab_materialized_and_navigate(
        &self,
        tab_id: TabId,
        url: &str,
    ) -> Result<(), EngineError> {
        let client = self.client().await?;
        let (existing_session, viewport, scale, is_active) = {
            let mut guard = self.inner.write().await;
            let vp = guard.viewport_size;
            let sc = guard.viewport_scale;
            let active = guard.active_tab == Some(tab_id);
            let tab = guard
                .tabs
                .iter_mut()
                .find(|t| t.id == tab_id)
                .ok_or_else(|| EngineError::TabNotFound(tab_id.to_string()))?;
            tab.url = url.to_owned();
            if tab.title.is_empty() || tab.title == "Start Page" {
                tab.title = url_display_host(url);
            }
            tab.is_loading = true;
            (tab.session_id.clone(), vp, sc, active)
        };

        let session_id = if let Some(sid) = existing_session {
            if is_active {
                let needs_start = {
                    let guard = self.inner.read().await;
                    guard.screencast_session.as_deref() != Some(sid.as_str())
                };
                if needs_start {
                    self.start_screencast_for_session(&client, &sid).await?;
                }
            }
            client.page_navigate(&sid, url).await?;
            sid
        } else {
            // Create at about:blank first so Page domain + screencast are attached before
            // the first paint of the target URL.
            let target_id = client.create_target("about:blank").await?;
            let sid = client.attach_to_target(&target_id).await?;
            client.page_enable(&sid).await?;
            self.sync_target_window_bounds(&client, &target_id, viewport.0, viewport.1)
                .await;
            client
                .emulation_set_viewport(&sid, viewport.0, viewport.1, scale)
                .await?;
            {
                let mut guard = self.inner.write().await;
                if let Some(tab) = guard.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.target_id = Some(target_id.clone());
                    tab.session_id = Some(sid.clone());
                }
            }
            if is_active {
                let _ = client.activate_target(&target_id).await;
                self.start_screencast_for_session(&client, &sid).await?;
            }
            client.page_navigate(&sid, url).await?;
            sid
        };

        if is_active {
            // Schedule a fallback snapshot shortly after navigation starts in case the page
            // paints very fast or stays completely static.
            let eng = self.clone();
            let snap_client = client.clone();
            let snap_sid = session_id.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(450)).await;
                eng.push_snapshot_frame(&snap_client, &snap_sid).await;
            });
        }
        Ok(())
    }

    async fn start_screencast_for_session(
        &self,
        client: &CdpClient,
        session_id: &str,
    ) -> Result<(), EngineError> {
        let (prev_sid, (w, h), scale, prefer_dark, target_id) = {
            let mut guard = self.inner.write().await;
            let prev = guard.screencast_session.replace(session_id.to_owned());
            let tid = guard
                .tabs
                .iter()
                .find(|t| t.session_id.as_deref() == Some(session_id))
                .and_then(|t| t.target_id.clone());
            (prev, guard.viewport_size, guard.viewport_scale, guard.prefer_dark, tid)
        };
        if let Some(old) = prev_sid
            && old != session_id
        {
            let _ = client.emulation_set_focus_emulation(&old, false).await;
        }
        if let Some(tid) = target_id {
            self.sync_target_window_bounds(client, &tid, w, h).await;
        }
        let phys_w = ((w as f64) * scale).round().clamp(360.0, 3840.0) as u32;
        let phys_h = ((h as f64) * scale).round().clamp(240.0, 2160.0) as u32;
        let _ = client.emulation_set_viewport(session_id, w, h, scale).await;
        let _ = client.emulation_set_color_scheme(session_id, prefer_dark).await;
        let _ = client.page_bring_to_front(session_id).await;
        let _ = client.emulation_set_focus_emulation(session_id, true).await;
        client
            .page_start_screencast(session_id, phys_w, phys_h, 95)
            .await?;
        Ok(())
    }

    async fn stop_active_screencast(&self) {
        self.settle_gen.fetch_add(1, Ordering::AcqRel);
        let prev = {
            let mut guard = self.inner.write().await;
            guard.screencast_session.take()
        };
        if let (Some(sid), Ok(client)) = (prev, self.client().await) {
            let _ = client.emulation_set_focus_emulation(&sid, false).await;
            let _ = client.page_stop_screencast(&sid).await;
        }
    }

    pub async fn set_color_scheme(&self, dark: bool) {
        let (sessions, active_sid) = {
            let mut guard = self.inner.write().await;
            guard.prefer_dark = dark;
            let sids: Vec<String> = guard
                .tabs
                .iter()
                .filter_map(|t| t.session_id.clone())
                .collect();
            (sids, guard.screencast_session.clone())
        };
        if let Ok(client) = self.client().await {
            for sid in sessions {
                let _ = client.emulation_set_color_scheme(&sid, dark).await;
            }
            if let Some(sid) = active_sid {
                self.push_snapshot_frame(&client, &sid).await;
            }
        }
    }

    pub async fn resize_viewport(&self, width: u32, height: u32) {
        let scale = self.inner.read().await.viewport_scale;
        self.resize_viewport_scaled(width, height, scale).await;
    }

    pub async fn resize_viewport_scaled(&self, width: u32, height: u32, scale_factor: f64) {
        let w = width.clamp(360, 3840);
        let h = height.clamp(240, 2160);
        let scale = scale_factor.clamp(1.0, 2.0);
        let (session_id, target_id) = {
            let mut guard = self.inner.write().await;
            let (prev_w, prev_h) = guard.viewport_size;
            if prev_w.abs_diff(w) <= 1
                && prev_h.abs_diff(h) <= 1
                && (guard.viewport_scale - scale).abs() < 0.05
            {
                return;
            }
            guard.viewport_size = (w, h);
            guard.viewport_scale = scale;
            let sid = guard.screencast_session.clone();
            let tid = sid.as_deref().and_then(|s| {
                guard
                    .tabs
                    .iter()
                    .find(|t| t.session_id.as_deref() == Some(s))
                    .and_then(|t| t.target_id.clone())
            });
            (sid, tid)
        };

        if let (Some(sid), Ok(client)) = (session_id, self.client().await) {
            let phys_w = ((w as f64) * scale).round().clamp(360.0, 3840.0) as u32;
            let phys_h = ((h as f64) * scale).round().clamp(240.0, 2160.0) as u32;
            debug!(width = w, height = h, scale = scale, "Resizing Chromium viewport");
            if let Some(tid) = target_id {
                self.sync_target_window_bounds(&client, &tid, w, h).await;
            }
            let _ = client.emulation_set_viewport(&sid, w, h, scale).await;
            let _ = client.page_stop_screencast(&sid).await;
            let _ = client
                .page_start_screencast(&sid, phys_w, phys_h, 95)
                .await;
            self.push_snapshot_frame(&client, &sid).await;
        }
    }

    /// Find text in the active tab using CEF native find (in native mode) or `window.find` (CDP).
    pub async fn find_in_page(&self, query: &str, backwards: bool) -> Result<(usize, bool), EngineError> {
        let (native_mode, native_tx) = {
            let guard = self.inner.read().await;
            (guard.native_mode, guard.native_cmd_tx.clone())
        };
        if native_mode {
            if let Some(tx) = native_tx {
                let _ = tx.send(NativeCommand::FindInPage {
                    query: query.to_owned(),
                    backwards,
                });
            }
            return Ok((0, !query.is_empty()));
        }
        let Some(sid) = self.active_session_id().await else {
            return Ok((0, false));
        };
        if query.is_empty() {
            let _ = self
                .client()
                .await?
                .runtime_evaluate(&sid, "window.getSelection()?.removeAllRanges(); true")
                .await;
            return Ok((0, false));
        }
        let q_json = serde_json::to_string(query).unwrap_or_else(|_| "\"\"".into());
        let back = if backwards { "true" } else { "false" };
        let script = format!(
            r#"(() => {{
                const q = {q_json};
                const found = window.find(q, false, {back}, true, false, false, false);
                const text = (document.body?.innerText || '').toLowerCase();
                const needle = q.toLowerCase();
                let count = 0;
                if (needle.length > 0) {{
                    let idx = 0;
                    while ((idx = text.indexOf(needle, idx)) !== -1) {{
                        count++;
                        idx += needle.length;
                        if (count >= 999) break;
                    }}
                }}
                return {{ found, count }};
            }})()"#
        );
        let val = self.client().await?.runtime_evaluate(&sid, &script).await?;
        let found = val.get("found").and_then(Value::as_bool).unwrap_or(false);
        let count = val.get("count").and_then(Value::as_u64).unwrap_or(0) as usize;
        Ok((count, found))
    }

    pub async fn clear_find_in_page(&self) {
        let (native_mode, native_tx) = {
            let guard = self.inner.read().await;
            (guard.native_mode, guard.native_cmd_tx.clone())
        };
        if native_mode {
            if let Some(tx) = native_tx {
                let _ = tx.send(NativeCommand::CloseFindBar);
            }
            return;
        }
        if let (Some(sid), Ok(client)) = (self.active_session_id().await, self.client().await) {
            let _ = client
                .runtime_evaluate(&sid, "window.getSelection()?.removeAllRanges(); true")
                .await;
        }
    }

    async fn ensure_lazy_cdp_client(&self) -> Result<CdpClient, EngineError> {
        let (existing, ws_url, debug_port) = {
            let guard = self.inner.read().await;
            if let Some(host) = guard.host.as_ref() {
                return Ok(host.client().clone());
            }
            (
                guard.lazy_cdp_client.clone(),
                guard.status.cdp_ws_url.clone(),
                guard.status.debug_port,
            )
        };
        if let Some(client) = existing {
            return Ok(client);
        }
        let ws = match ws_url {
            Some(url) => url,
            None => {
                let port = debug_port.ok_or(EngineError::NotConnected)?;
                let info =
                    CdpClient::discover_ws_url(port, std::time::Duration::from_secs(3)).await?;
                let mut guard = self.inner.write().await;
                guard.status.cdp_ws_url = Some(info.web_socket_debugger_url.clone());
                info.web_socket_debugger_url
            }
        };
        let client = CdpClient::connect(&ws).await?;
        let mut guard = self.inner.write().await;
        guard.lazy_cdp_client = Some(client.clone());
        Ok(client)
    }

    /// Resolve `(CdpClient, session_id)` for the active tab. In native CEF mode this connects
    /// lazily on first agent call so normal human browsing keeps zero CDP sessions attached.
    async fn resolve_cdp_session(&self) -> Result<(CdpClient, String), EngineError> {
        let (has_host, native_mode, existing_sid, active_url) = {
            let guard = self.inner.read().await;
            let active = guard.active_tab.and_then(|aid| {
                guard.tabs.iter().find(|t| t.id == aid)
            });
            (
                guard.host.is_some(),
                guard.native_mode,
                active.and_then(|t| t.session_id.clone()),
                active.map(|t| t.url.clone()),
            )
        };

        if has_host {
            let client = self.client().await?;
            let sid = existing_sid.ok_or(EngineError::NotConnected)?;
            return Ok((client, sid));
        }
        if !native_mode {
            return Err(EngineError::NotConnected);
        }

        let client = self.ensure_lazy_cdp_client().await?;
        let targets = match client.get_targets().await {
            Ok(t) => t,
            Err(_) => {
                // Connection dropped; clear cached client and session and retry once.
                {
                    let mut guard = self.inner.write().await;
                    guard.lazy_cdp_client = None;
                    guard.cached_native_session = None;
                }
                let client = self.ensure_lazy_cdp_client().await?;
                client.get_targets().await?
            }
        };
        let page_targets: Vec<_> = targets
            .into_iter()
            .filter(|t| t.target_type == "page" && !t.url.starts_with("devtools://"))
            .collect();
        let chosen = active_url
            .as_deref()
            .and_then(|url| {
                page_targets
                    .iter()
                    .find(|t| t.url == url)
                    .or_else(|| page_targets.iter().find(|t| !url.is_empty() && t.url.starts_with(url)))
            })
            .or_else(|| page_targets.iter().find(|t| !t.url.is_empty() && t.url != "about:blank"))
            .or_else(|| page_targets.first())
            .ok_or(EngineError::NotConnected)?;
        if let Some((cached_tid, cached_sid)) =
            self.inner.read().await.cached_native_session.clone()
            && cached_tid == chosen.target_id
        {
            return Ok((client, cached_sid));
        }
        let sid = client.attach_to_target(&chosen.target_id).await?;
        self.inner.write().await.cached_native_session = Some((chosen.target_id.clone(), sid.clone()));
        Ok((client, sid))
    }

    async fn active_session_id(&self) -> Option<String> {
        let guard = self.inner.read().await;
        let active = guard.active_tab?;
        guard
            .tabs
            .iter()
            .find(|t| t.id == active)
            .and_then(|t| t.session_id.clone())
    }

    pub async fn go_back(&self) -> Result<bool, EngineError> {
        let (native_mode, native_tx) = {
            let guard = self.inner.read().await;
            (guard.native_mode, guard.native_cmd_tx.clone())
        };
        if native_mode {
            if let Some(tx) = native_tx {
                let _ = tx.send(NativeCommand::GoBack);
                return Ok(true);
            }
            return Ok(false);
        }
        let Ok((client, sid)) = self.resolve_cdp_session().await else {
            return Ok(false);
        };
        Ok(client.page_history_navigate(&sid, -1).await?)
    }

    pub async fn go_forward(&self) -> Result<bool, EngineError> {
        let (native_mode, native_tx) = {
            let guard = self.inner.read().await;
            (guard.native_mode, guard.native_cmd_tx.clone())
        };
        if native_mode {
            if let Some(tx) = native_tx {
                let _ = tx.send(NativeCommand::GoForward);
                return Ok(true);
            }
            return Ok(false);
        }
        let Ok((client, sid)) = self.resolve_cdp_session().await else {
            return Ok(false);
        };
        Ok(client.page_history_navigate(&sid, 1).await?)
    }

    pub async fn reload(&self) -> Result<(), EngineError> {
        let (native_mode, native_tx) = {
            let guard = self.inner.read().await;
            (guard.native_mode, guard.native_cmd_tx.clone())
        };
        if native_mode {
            if let Some(tx) = native_tx {
                let _ = tx.send(NativeCommand::Reload);
            }
            return Ok(());
        }
        let Ok((client, sid)) = self.resolve_cdp_session().await else {
            return Ok(());
        };
        client.page_reload(&sid).await?;
        Ok(())
    }

    pub async fn dispatch_mouse(
        &self,
        event_type: MouseEventType,
        x: f64,
        y: f64,
        button: MouseButtonKind,
        click_count: i32,
    ) -> Result<(), EngineError> {
        let Ok((client, sid)) = self.resolve_cdp_session().await else {
            return Ok(());
        };
        client
            .input_mouse_event(&sid, event_type, x, y, button, click_count)
            .await?;
        Ok(())
    }

    pub async fn dispatch_scroll(
        &self,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    ) -> Result<(), EngineError> {
        let Ok((client, sid)) = self.resolve_cdp_session().await else {
            return Ok(());
        };
        client
            .input_mouse_wheel(&sid, x, y, delta_x, delta_y)
            .await?;
        Ok(())
    }

    pub async fn dispatch_key(
        &self,
        key: &str,
        text: Option<&str>,
        modifiers: i32,
    ) -> Result<(), EngineError> {
        self.dispatch_key_with_commands(key, text, modifiers, &[])
            .await
    }

    pub async fn dispatch_key_with_commands(
        &self,
        key: &str,
        text: Option<&str>,
        modifiers: i32,
        commands: &[&str],
    ) -> Result<(), EngineError> {
        let Ok((client, sid)) = self.resolve_cdp_session().await else {
            return Ok(());
        };
        client
            .input_key_event_with_commands(
                &sid,
                KeyEventType::KeyDown,
                key,
                text,
                modifiers,
                commands,
            )
            .await?;
        client
            .input_key_event_with_commands(&sid, KeyEventType::KeyUp, key, None, modifiers, &[])
            .await?;
        Ok(())
    }

    pub async fn insert_text(&self, text: &str) -> Result<(), EngineError> {
        let Ok((client, sid)) = self.resolve_cdp_session().await else {
            return Ok(());
        };
        client.input_insert_text(&sid, text).await?;
        Ok(())
    }

    pub async fn click_point(&self, x: f64, y: f64) -> Result<(), EngineError> {
        self.dispatch_mouse(MouseEventType::MouseMoved, x, y, MouseButtonKind::None, 0)
            .await?;
        self.dispatch_mouse(MouseEventType::MousePressed, x, y, MouseButtonKind::Left, 1)
            .await?;
        self.dispatch_mouse(MouseEventType::MouseReleased, x, y, MouseButtonKind::Left, 1)
            .await?;
        Ok(())
    }

    pub async fn evaluate_js(&self, expression: &str) -> Result<Value, EngineError> {
        let (client, sid) = self.resolve_cdp_session().await?;
        Ok(client.runtime_evaluate(&sid, expression).await?)
    }

    pub async fn capture_screenshot_png(&self) -> Result<Vec<u8>, EngineError> {
        let (client, sid) = self.resolve_cdp_session().await?;
        Ok(client.page_capture_screenshot_png(&sid).await?)
    }

    /// Extract rich structured context from the active tab (title, URL, visible text,
    /// links, interactive elements with coordinates, and accessibility summary).
    pub async fn extract_active_page_context(&self) -> Result<PageContext, EngineError> {
        let tab = self
            .active_tab()
            .await
            .ok_or_else(|| EngineError::TabNotFound("no active tab".into()))?;

        if tab.url == "solar://newtab" {
            return Ok(PageContext {
                tab_id: tab.id,
                url: tab.url,
                title: tab.title,
                text_excerpt: "Solar Start Page — navigate to any URL to inspect live page content."
                    .into(),
                links: vec![],
                interactive_elements: vec![],
                ax_summary: "Start Page (no external DOM loaded)".into(),
            });
        }

        let Ok((client, sid)) = self.resolve_cdp_session().await else {
            return Ok(PageContext {
                tab_id: tab.id,
                url: tab.url,
                title: tab.title,
                text_excerpt: "Solar Start Page — navigate to any URL to inspect live page content."
                    .into(),
                links: vec![],
                interactive_elements: vec![],
                ax_summary: "Start Page (no external DOM loaded)".into(),
            });
        };
        let script = r#"(() => {
            const text = (document.body?.innerText || '').replace(/\s+/g, ' ').trim().slice(0, 6000);
            const links = Array.from(document.querySelectorAll('a[href]')).slice(0, 25).map(a => ({
                text: (a.innerText || a.getAttribute('aria-label') || '').trim().slice(0, 80),
                href: a.href
            })).filter(l => l.href);
            const interactive = Array.from(document.querySelectorAll('a,button,input,textarea,select,[role="button"]'))
                .slice(0, 40)
                .map((el, idx) => {
                    const rect = el.getBoundingClientRect();
                    return {
                        tag: el.tagName.toLowerCase(),
                        role: el.getAttribute('role') || el.tagName.toLowerCase(),
                        label: (el.innerText || el.getAttribute('aria-label') || el.getAttribute('placeholder') || el.name || '').trim().slice(0, 80),
                        selector: el.id ? '#' + el.id : el.tagName.toLowerCase() + ':nth-of-type(' + (idx + 1) + ')',
                        x: Math.round(rect.left + rect.width / 2),
                        y: Math.round(rect.top + rect.height / 2)
                    };
                })
                .filter(e => e.x > 0 && e.y > 0);
            return { title: document.title || '', url: location.href, text, links, interactive };
        })()"#;

        let val = client.runtime_evaluate(&sid, script).await?;
        let title = val
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or(&tab.title)
            .to_owned();
        let url = val
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or(&tab.url)
            .to_owned();
        let text_excerpt = val
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let links: Vec<PageLink> = val
            .get("links")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let interactive_elements: Vec<InteractiveElement> = val
            .get("interactive")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();

        let ax_summary = match client.accessibility_get_tree(&sid).await {
            Ok(ax) => {
                let count = ax
                    .get("nodes")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                format!("{count} accessibility nodes indexed")
            }
            Err(_) => "AX tree unavailable".into(),
        };

        Ok(PageContext {
            tab_id: tab.id,
            url,
            title,
            text_excerpt,
            links,
            interactive_elements,
            ax_summary,
        })
    }
}

/// Atomically claim `seq` if and only if it is strictly newer than the last published frame.
/// Prevents out-of-order `spawn_blocking` decodes from overwriting newer frames.
pub fn try_claim_frame_seq(published: &AtomicU64, seq: u64) -> bool {
    let mut current = published.load(Ordering::Acquire);
    while seq > current {
        match published.compare_exchange_weak(
            current,
            seq,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return true,
            Err(observed) => current = observed,
        }
    }
    false
}

fn url_display_host(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_owned()))
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| url.to_owned())
}

fn runtime_discovery_path() -> std::path::PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("Solar")
        .join("runtime.json")
}

fn generate_control_token() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn write_runtime_discovery_file(status: &EngineStatus) {
    let path = runtime_discovery_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let port = status.debug_port.unwrap_or(0);
    let payload = serde_json::json!({
        "cdp_ws_url": status.cdp_ws_url,
        "cdp_http_url": if port > 0 { Some(format!("http://127.0.0.1:{port}")) } else { None },
        "control_http_url": status.control_http_url,
        "control_token": status.control_token,
        "debug_port": status.debug_port,
        "host_pid": status.host_pid,
        "app_pid": std::process::id(),
        "browser_version": status.browser_version,
        "profile_dir": status.profile_dir,
        "updated_at": Utc::now().to_rfc3339(),
    });
    if let Ok(text) = serde_json::to_string_pretty(&payload) {
        let tmp_path = path.with_extension(format!("tmp.{}", std::process::id()));
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).write(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        if let Ok(mut f) = opts.open(&tmp_path) {
            use std::io::Write;
            let ok = f.write_all(text.as_bytes()).is_ok() && f.flush().is_ok();
            drop(f);
            if ok {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ =
                        std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));
                }
                let _ = std::fs::rename(&tmp_path, &path);
            } else {
                let _ = std::fs::remove_file(&tmp_path);
            }
        }
    }
}

fn remove_runtime_discovery_file() {
    let _ = std::fs::remove_file(runtime_discovery_path());
}

async fn fetch_page_targets(debug_port: u16) -> Vec<(String, String)> {
    if debug_port == 0 {
        return Vec::new();
    }
    let Ok(client) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_millis(750))
        .build()
    else {
        return Vec::new();
    };
    let Ok(resp) = client
        .get(format!("http://127.0.0.1:{debug_port}/json/list"))
        .send()
        .await
    else {
        return Vec::new();
    };
    let Ok(items) = resp.json::<Vec<Value>>().await else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter(|item| {
            item.get("type").and_then(Value::as_str) == Some("page")
                && !item
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .starts_with("devtools://")
        })
        .filter_map(|item| {
            let id = item.get("id").and_then(Value::as_str)?.to_owned();
            let url = item
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            Some((id, url))
        })
        .collect()
}

async fn read_http_request(
    stream: &mut TcpStream,
) -> Option<(String, String, HashMap<String, String>, Vec<u8>)> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    let header_end = loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 64 * 1024 {
            return None;
        }
    };

    let head = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head.split("\r\n");
    let req_line = lines.next()?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();

    let mut headers = HashMap::new();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_owned();
            if key == "content-length" {
                content_length = val.parse::<usize>().unwrap_or(0).min(1024 * 1024);
            }
            headers.insert(key, val);
        }
    }

    let mut body = buf[header_end..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);
    Some((method, path, headers, body))
}

async fn write_json_response(stream: &mut TcpStream, status: &str, payload: &Value) {
    let body = serde_json::to_vec(payload).unwrap_or_else(|_| b"{}".to_vec());
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes()).await;
    let _ = stream.write_all(&body).await;
    let _ = stream.flush().await;
}

async fn handle_control_connection(
    mut stream: TcpStream,
    engine: BrowserEngine,
    debug_port: u16,
    expected_token: &str,
) {
    let Some((method, path, headers, body)) = read_http_request(&mut stream).await else {
        return;
    };

    // Block all browser-initiated cross-origin / simple requests unconditionally.
    if headers.contains_key("origin")
        || headers
            .get("sec-fetch-site")
            .is_some_and(|v| !v.eq_ignore_ascii_case("none"))
    {
        write_json_response(
            &mut stream,
            "403 Forbidden",
            &serde_json::json!({ "ok": false, "error": "Browser cross-origin requests forbidden" }),
        )
        .await;
        return;
    }

    // Keep /health unauthenticated for liveness checks; protect every other route.
    if !(method == "GET" && path == "/health") {
        let presented = headers
            .get("authorization")
            .and_then(|v| {
                let (scheme, tok) = v.split_once(' ')?;
                scheme.eq_ignore_ascii_case("bearer").then_some(tok.trim())
            })
            .unwrap_or("");
        if expected_token.is_empty()
            || !constant_time_eq(presented.as_bytes(), expected_token.as_bytes())
        {
            write_json_response(
                &mut stream,
                "401 Unauthorized",
                &serde_json::json!({ "ok": false, "error": "Missing or invalid Authorization bearer token" }),
            )
            .await;
            return;
        }
        if method == "POST" && !body.is_empty() {
            let is_json = headers
                .get("content-type")
                .is_some_and(|ct| ct.trim().to_ascii_lowercase().starts_with("application/json"));
            if !is_json {
                write_json_response(
                    &mut stream,
                    "415 Unsupported Media Type",
                    &serde_json::json!({ "ok": false, "error": "Expected Content-Type: application/json" }),
                )
                .await;
                return;
            }
        }
    }

    let parsed_body: Value = if body.is_empty() {
        Value::Object(Default::default())
    } else {
        serde_json::from_slice(&body).unwrap_or_else(|_| Value::Object(Default::default()))
    };

    match (method.as_str(), path.as_str()) {
        ("GET", "/health") => {
            write_json_response(
                &mut stream,
                "200 OK",
                &serde_json::json!({ "ok": true, "native_cef": true }),
            )
            .await;
        }
        ("GET", "/tabs") => {
            let (tabs, active) = engine.tabs().await;
            write_json_response(
                &mut stream,
                "200 OK",
                &serde_json::json!({ "active_tab": active, "tabs": tabs }),
            )
            .await;
        }
        ("POST", "/tabs/open") => {
            let raw_url = parsed_body
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let target_url = if raw_url.is_empty() || raw_url == "about:blank" {
                "data:text/html,<!doctype html><html><body></body></html>"
            } else {
                raw_url
            };
            let existing: HashSet<String> = fetch_page_targets(debug_port)
                .await
                .into_iter()
                .map(|(id, _)| id)
                .collect();

            match engine.open_tab(target_url, true).await {
                Ok(tab) => {
                    let mut target_id: Option<String> = None;
                    if debug_port > 0 {
                        let deadline =
                            tokio::time::Instant::now() + std::time::Duration::from_secs(4);
                        while tokio::time::Instant::now() < deadline {
                            let current = fetch_page_targets(debug_port).await;
                            if let Some((id, _)) = current.iter().find(|(id, _)| !existing.contains(id))
                            {
                                target_id = Some(id.clone());
                                break;
                            }
                            if let Some((id, _)) = current.iter().find(|(_, u)| u == target_url) {
                                target_id = Some(id.clone());
                                break;
                            }
                            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        }
                    }
                    write_json_response(
                        &mut stream,
                        "200 OK",
                        &serde_json::json!({
                            "tab_id": tab.id.to_string(),
                            "target_id": target_id,
                            "url": tab.url,
                        }),
                    )
                    .await;
                }
                Err(err) => {
                    write_json_response(
                        &mut stream,
                        "500 Internal Server Error",
                        &serde_json::json!({ "ok": false, "error": err.to_string() }),
                    )
                    .await;
                }
            }
        }
        ("POST", "/tabs/close") => {
            if let Some(id_str) = parsed_body.get("tab_id").and_then(Value::as_str)
                && let Ok(uuid) = uuid::Uuid::parse_str(id_str)
            {
                let _ = engine.close_tab(TabId(uuid)).await;
                write_json_response(&mut stream, "200 OK", &serde_json::json!({ "ok": true })).await;
            } else {
                write_json_response(
                    &mut stream,
                    "400 Bad Request",
                    &serde_json::json!({ "ok": false, "error": "Invalid or missing tab_id" }),
                )
                .await;
            }
        }
        ("POST", "/tabs/navigate") => {
            let url = parsed_body
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("solar://newtab");
            match engine.navigate_active(url).await {
                Ok(dest) => {
                    write_json_response(
                        &mut stream,
                        "200 OK",
                        &serde_json::json!({ "ok": true, "url": dest }),
                    )
                    .await;
                }
                Err(err) => {
                    write_json_response(
                        &mut stream,
                        "500 Internal Server Error",
                        &serde_json::json!({ "ok": false, "error": err.to_string() }),
                    )
                    .await;
                }
            }
        }
        ("POST", "/find") => {
            let query = parsed_body
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("");
            let backwards = parsed_body
                .get("backwards")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let _ = engine.find_in_page(query, backwards).await;
            write_json_response(&mut stream, "200 OK", &serde_json::json!({ "ok": true })).await;
        }
        ("POST", "/find/close") => {
            engine.clear_find_in_page().await;
            write_json_response(&mut stream, "200 OK", &serde_json::json!({ "ok": true })).await;
        }
        ("GET", "/agent/status") => {
            let payload = engine.agent_status();
            write_json_response(&mut stream, "200 OK", &payload).await;
        }
        ("POST", "/agent/workflow") => {
            let wf = parsed_body
                .get("workflow")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if wf.is_empty() {
                write_json_response(
                    &mut stream,
                    "400 Bad Request",
                    &serde_json::json!({ "ok": false, "error": "Missing required `workflow`" }),
                )
                .await;
            } else {
                let tx = engine.inner.read().await.native_cmd_tx.clone();
                if let Some(tx) = tx {
                    let _ = tx.send(NativeCommand::RunWorkflow(wf.to_owned()));
                    write_json_response(&mut stream, "200 OK", &serde_json::json!({ "ok": true }))
                        .await;
                } else {
                    write_json_response(
                        &mut stream,
                        "503 Service Unavailable",
                        &serde_json::json!({ "ok": false, "error": "Native UI command sink not registered" }),
                    )
                    .await;
                }
            }
        }
        ("POST", "/agent/rate") => {
            let rating = parsed_body
                .get("rating")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_default();
            if rating != "up" && rating != "down" {
                write_json_response(
                    &mut stream,
                    "400 Bad Request",
                    &serde_json::json!({ "ok": false, "error": "Expected `rating` to be \"up\" or \"down\"" }),
                )
                .await;
            } else {
                let reason = parsed_body
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let export_dpo = parsed_body
                    .get("export_dpo")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let tx = engine.inner.read().await.native_cmd_tx.clone();
                if let Some(tx) = tx {
                    let _ = tx.send(NativeCommand::RateLastAgent {
                        up: rating == "up",
                        reason,
                        export_dpo,
                    });
                    write_json_response(&mut stream, "200 OK", &serde_json::json!({ "ok": true }))
                        .await;
                } else {
                    write_json_response(
                        &mut stream,
                        "503 Service Unavailable",
                        &serde_json::json!({ "ok": false, "error": "Native UI command sink not registered" }),
                    )
                    .await;
                }
            }
        }
        ("POST", "/agent/run") => {
            let prompt = parsed_body
                .get("prompt")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if prompt.is_empty() {
                write_json_response(
                    &mut stream,
                    "400 Bad Request",
                    &serde_json::json!({ "ok": false, "error": "Missing required `prompt`" }),
                )
                .await;
            } else {
                let harness = parsed_body
                    .get("harness")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let tx = engine.inner.read().await.native_cmd_tx.clone();
                if let Some(tx) = tx {
                    let _ = tx.send(NativeCommand::RunAgent {
                        prompt: prompt.to_owned(),
                        harness,
                    });
                    write_json_response(&mut stream, "200 OK", &serde_json::json!({ "ok": true }))
                        .await;
                } else {
                    write_json_response(
                        &mut stream,
                        "503 Service Unavailable",
                        &serde_json::json!({ "ok": false, "error": "Native UI command sink not registered" }),
                    )
                    .await;
                }
            }
        }
        _ => {
            write_json_response(
                &mut stream,
                "404 Not Found",
                &serde_json::json!({ "ok": false, "error": "Not found" }),
            )
            .await;
        }
    }
}
