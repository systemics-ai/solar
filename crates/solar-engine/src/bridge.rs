use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use serde_json::Value;
use solar_cdp::{CdpClient, KeyEventType, MouseButtonKind, MouseEventType};
use tokio::sync::{RwLock, broadcast, watch};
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
pub struct EngineStatus {
    pub connected: bool,
    pub browser_version: String,
    pub cdp_ws_url: Option<String>,
    pub debug_port: Option<u16>,
    pub host_pid: Option<u32>,
    pub profile_dir: String,
    pub error: Option<String>,
    pub frames_rendered: u64,
    pub crash_recoveries: u32,
}

struct EngineInner {
    host: Option<ChromiumHost>,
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
    frame_seq: Arc<AtomicU64>,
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
        };
        let active_id = first_tab.id;
        let (frame_tx, _) = watch::channel(None);
        let (download_tx, _) = broadcast::channel(64);

        Self {
            inner: Arc::new(RwLock::new(EngineInner {
                host: None,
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
                    host_pid: None,
                    profile_dir: String::new(),
                    error: None,
                    frames_rendered: 0,
                    crash_recoveries: 0,
                },
            })),
            frame_tx: Arc::new(frame_tx),
            download_tx,
            frame_seq: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn subscribe_frames(&self) -> watch::Receiver<Option<Arc<ViewportFrame>>> {
        self.frame_tx.subscribe()
    }

    pub fn subscribe_downloads(&self) -> broadcast::Receiver<DownloadEvent> {
        self.download_tx.subscribe()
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

    /// Gracefully terminate the out-of-process Chromium host so profile locks are released.
    pub async fn shutdown(&self) {
        let host = {
            let mut guard = self.inner.write().await;
            guard.screencast_session = None;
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
                    .unwrap_or_else(|| std::path::PathBuf::from("/tmp"))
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
                        tokio::task::spawn_blocking(move || {
                            match ViewportFrame::decode_base64_to_bgra(&data, seq) {
                                Ok(frame) => {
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
        let Ok(bytes) = client.page_capture_screenshot_jpeg(session_id, 86).await else {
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
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(frame) = ViewportFrame::decode_bytes_to_bgra(&bytes, seq) {
                debug!(
                    seq,
                    width = frame.width,
                    height = frame.height,
                    "Published fallback snapshot frame"
                );
                let _ = frame_tx.send(Some(Arc::new(frame)));
            }
        })
        .await;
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
        };
        let tab_id = tab.id;

        {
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
        }

        if activate {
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
        let (target_to_close, next_active) = {
            let mut guard = self.inner.write().await;
            let idx = guard
                .tabs
                .iter()
                .position(|t| t.id == tab_id)
                .ok_or_else(|| EngineError::TabNotFound(tab_id.to_string()))?;
            let removed = guard.tabs.remove(idx);

            if guard.tabs.is_empty() {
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
                };
                let fid = fallback.id;
                guard.tabs.push(fallback);
                guard.active_tab = Some(fid);
                (removed.target_id, Some(fid))
            } else if guard.active_tab == Some(tab_id) {
                let next_idx = idx.min(guard.tabs.len() - 1);
                let nid = guard.tabs[next_idx].id;
                guard.active_tab = Some(nid);
                (removed.target_id, Some(nid))
            } else {
                (removed.target_id, None)
            }
        };

        if let (Some(tid), Ok(client)) = (target_to_close, self.client().await) {
            let _ = client.close_target(&tid).await;
        }
        if let Some(next_id) = next_active {
            let _ = self.switch_tab(next_id).await;
        }
        Ok(())
    }

    pub async fn switch_tab(&self, tab_id: TabId) -> Result<TabInfo, EngineError> {
        let url_and_session = {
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
            found.ok_or_else(|| EngineError::TabNotFound(tab_id.to_string()))?
        };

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
        let tab_id = self
            .inner
            .read()
            .await
            .active_tab
            .ok_or_else(|| EngineError::TabNotFound("no active tab".into()))?;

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
        let ((w, h), scale, prefer_dark) = {
            let mut guard = self.inner.write().await;
            guard.screencast_session = Some(session_id.to_owned());
            (guard.viewport_size, guard.viewport_scale, guard.prefer_dark)
        };
        let phys_w = ((w as f64) * scale).round().clamp(360.0, 3840.0) as u32;
        let phys_h = ((h as f64) * scale).round().clamp(240.0, 2160.0) as u32;
        let _ = client.emulation_set_viewport(session_id, w, h, scale).await;
        let _ = client.emulation_set_color_scheme(session_id, prefer_dark).await;
        client
            .page_start_screencast(session_id, phys_w, phys_h, 85)
            .await?;
        Ok(())
    }

    async fn stop_active_screencast(&self) {
        let prev = {
            let mut guard = self.inner.write().await;
            guard.screencast_session.take()
        };
        if let (Some(sid), Ok(client)) = (prev, self.client().await) {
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
        let session_id = {
            let mut guard = self.inner.write().await;
            if guard.viewport_size == (w, h) && (guard.viewport_scale - scale).abs() < 0.05 {
                return;
            }
            guard.viewport_size = (w, h);
            guard.viewport_scale = scale;
            guard.screencast_session.clone()
        };

        if let (Some(sid), Ok(client)) = (session_id, self.client().await) {
            let phys_w = ((w as f64) * scale).round().clamp(360.0, 3840.0) as u32;
            let phys_h = ((h as f64) * scale).round().clamp(240.0, 2160.0) as u32;
            debug!(width = w, height = h, scale = scale, "Resizing Chromium viewport");
            let _ = client.emulation_set_viewport(&sid, w, h, scale).await;
            let _ = client.page_stop_screencast(&sid).await;
            let _ = client
                .page_start_screencast(&sid, phys_w, phys_h, 85)
                .await;
            self.push_snapshot_frame(&client, &sid).await;
        }
    }

    /// Find text in the active tab using `window.find` and return match count estimate.
    pub async fn find_in_page(&self, query: &str, backwards: bool) -> Result<(usize, bool), EngineError> {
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
        if let (Some(sid), Ok(client)) = (self.active_session_id().await, self.client().await) {
            let _ = client
                .runtime_evaluate(&sid, "window.getSelection()?.removeAllRanges(); true")
                .await;
        }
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
        let Some(sid) = self.active_session_id().await else {
            return Ok(false);
        };
        Ok(self.client().await?.page_history_navigate(&sid, -1).await?)
    }

    pub async fn go_forward(&self) -> Result<bool, EngineError> {
        let Some(sid) = self.active_session_id().await else {
            return Ok(false);
        };
        Ok(self.client().await?.page_history_navigate(&sid, 1).await?)
    }

    pub async fn reload(&self) -> Result<(), EngineError> {
        let Some(sid) = self.active_session_id().await else {
            return Ok(());
        };
        self.client().await?.page_reload(&sid).await?;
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
        let Some(sid) = self.active_session_id().await else {
            return Ok(());
        };
        self.client()
            .await?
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
        let Some(sid) = self.active_session_id().await else {
            return Ok(());
        };
        self.client()
            .await?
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
        let Some(sid) = self.active_session_id().await else {
            return Ok(());
        };
        let client = self.client().await?;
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
        let Some(sid) = self.active_session_id().await else {
            return Ok(());
        };
        self.client().await?.input_insert_text(&sid, text).await?;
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
        let Some(sid) = self.active_session_id().await else {
            return Err(EngineError::NotConnected);
        };
        Ok(self.client().await?.runtime_evaluate(&sid, expression).await?)
    }

    pub async fn capture_screenshot_png(&self) -> Result<Vec<u8>, EngineError> {
        let Some(sid) = self.active_session_id().await else {
            return Err(EngineError::NotConnected);
        };
        Ok(self.client().await?.page_capture_screenshot_png(&sid).await?)
    }

    /// Extract rich structured context from the active tab (title, URL, visible text,
    /// links, interactive elements with coordinates, and accessibility summary).
    pub async fn extract_active_page_context(&self) -> Result<PageContext, EngineError> {
        let tab = self
            .active_tab()
            .await
            .ok_or_else(|| EngineError::TabNotFound("no active tab".into()))?;

        let Some(sid) = tab.session_id.clone() else {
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

        let client = self.client().await?;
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

fn write_runtime_discovery_file(status: &EngineStatus) {
    let path = runtime_discovery_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let port = status.debug_port.unwrap_or(0);
    let payload = serde_json::json!({
        "cdp_ws_url": status.cdp_ws_url,
        "cdp_http_url": if port > 0 { Some(format!("http://127.0.0.1:{port}")) } else { None },
        "debug_port": status.debug_port,
        "host_pid": status.host_pid,
        "app_pid": std::process::id(),
        "browser_version": status.browser_version,
        "profile_dir": status.profile_dir,
        "updated_at": Utc::now().to_rfc3339(),
    });
    if let Ok(text) = serde_json::to_string_pretty(&payload) {
        let _ = std::fs::write(path, text);
    }
}

fn remove_runtime_discovery_file() {
    let _ = std::fs::remove_file(runtime_discovery_path());
}
