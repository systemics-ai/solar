use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{Local, Utc};
use gpui::{
    App, Bounds, Context, Entity, FocusHandle, Focusable, Hsla, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, RenderImage, ScrollEvent, ScrollHandle, Task,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowOptions, actions, div,
    img, point, prelude::*, px, size, svg,
};
use solar_agent::{
    AgentEvent, CustomOpenAiEndpoint, HarnessKind, OAuthLaunch, ProviderKind, WorkflowPreset,
    builtin_workflows, fetch_openai_compatible_models, resolve_provider_auth, run_agent,
    start_provider_auth,
};
use solar_engine::{
    BrowserEngine, ChromiumConfig, EngineStatus, MouseButtonKind, MouseEventType, TabId, TabInfo,
};
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch};

use crate::controllers::{
    BookmarkController, DownloadController, DownloadState, FindBarController,
};
use crate::input::{SolarTextInput, TextInputEvent};
use crate::sidebar::{AgentSidebarState, ThreadItem};
use crate::theme::{SolarTheme, ThemeMode};
use crate::viewport::{ViewportBoundsObserver, viewport_frame_to_render_image};

actions!(
    solar_browser,
    [
        FocusOmnibox,
        NewTab,
        CloseTab,
        NextTab,
        PrevTab,
        DetachActiveTab,
        SwitchTab1,
        SwitchTab2,
        SwitchTab3,
        SwitchTab4,
        SwitchTab5,
        SwitchTab6,
        SwitchTab7,
        SwitchTab8,
        SwitchTab9,
        ReloadTab,
        NavigateBack,
        NavigateForward,
        FindInPage,
        FindNext,
        FindPrevious,
        BookmarkActiveTab,
        ToggleBookmarksBar,
        ToggleDownloads,
        ToggleSidebar,
        ToggleTheme,
        QuitApp,
    ]
);

pub struct SolarBrowser {
    runtime: Arc<Runtime>,
    engine: BrowserEngine,
    focus_handle: FocusHandle,
    viewport_focus: FocusHandle,
    omnibox: Entity<SolarTextInput>,
    agent_input: Entity<SolarTextInput>,
    find_input: Entity<SolarTextInput>,
    custom_name_input: Entity<SolarTextInput>,
    custom_bin_input: Entity<SolarTextInput>,
    custom_args_input: Entity<SolarTextInput>,
    provider_token_input: Entity<SolarTextInput>,
    custom_model_input: Entity<SolarTextInput>,
    endpoint_name_input: Entity<SolarTextInput>,
    endpoint_url_input: Entity<SolarTextInput>,
    endpoint_model_input: Entity<SolarTextInput>,
    endpoint_key_input: Entity<SolarTextInput>,
    theme_mode: ThemeMode,
    theme_pinned: bool,
    tabs: Vec<TabInfo>,
    active_tab: Option<TabId>,
    engine_status: EngineStatus,
    current_frame: Option<Arc<RenderImage>>,
    viewport_bounds: Arc<Mutex<Option<Bounds<gpui::Pixels>>>>,
    viewport_scale: Arc<Mutex<f32>>,
    bookmarks: BookmarkController,
    downloads: DownloadController,
    find_bar: FindBarController,
    sidebar: AgentSidebarState,
    chat_scroll: ScrollHandle,
    thinking_tick: u64,
    run_started_at: Option<Instant>,
    agent_events_tx: mpsc::UnboundedSender<AgentEvent>,
    agent_cancel_tx: Option<watch::Sender<bool>>,
    _pump_task: Task<()>,
}

impl SolarBrowser {
    pub fn new(
        runtime: Arc<Runtime>,
        engine: BrowserEngine,
        forced_theme: Option<ThemeMode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_boot(runtime, engine, true, forced_theme, window, cx)
    }

    pub fn new_detached(
        runtime: Arc<Runtime>,
        engine: BrowserEngine,
        forced_theme: Option<ThemeMode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_boot(runtime, engine, false, forced_theme, window, cx)
    }

    fn new_with_boot(
        runtime: Arc<Runtime>,
        engine: BrowserEngine,
        should_boot: bool,
        forced_theme: Option<ThemeMode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_mode =
            forced_theme.unwrap_or_else(|| ThemeMode::from_appearance(window.appearance()));
        let theme = SolarTheme::for_mode(initial_mode);
        let omnibox = cx.new(|cx| {
            SolarTextInput::new(
                "Search or enter website…",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(13.0),
                cx,
            )
        });
        let agent_input = cx.new(|cx| {
            SolarTextInput::new(
                "Ask Solar anything…",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(12.5),
                cx,
            )
        });
        let find_input = cx.new(|cx| {
            SolarTextInput::new(
                "Find in page…",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(12.0),
                cx,
            )
        });
        let custom_name_input = cx.new(|cx| {
            SolarTextInput::new(
                "Agent name (e.g. Aider, Goose)",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.5),
                cx,
            )
        });
        let custom_bin_input = cx.new(|cx| {
            SolarTextInput::new(
                "CLI binary or path (e.g. aider)",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.5),
                cx,
            )
        });
        let custom_args_input = cx.new(|cx| {
            SolarTextInput::new(
                "Args (e.g. --message {prompt})",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.5),
                cx,
            )
        });
        let provider_token_input = cx.new(|cx| {
            SolarTextInput::new(
                "Paste API key or OAuth token…",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.5),
                cx,
            )
        });
        let custom_model_input = cx.new(|cx| {
            SolarTextInput::new(
                "Custom model ID (e.g. gpt-5.2, llama-3.3-70b)",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.0),
                cx,
            )
        });
        let endpoint_name_input = cx.new(|cx| {
            SolarTextInput::new(
                "Endpoint name (e.g. LM Studio, Groq, vLLM)",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.0),
                cx,
            )
        });
        let endpoint_url_input = cx.new(|cx| {
            SolarTextInput::new(
                "Base URL (e.g. http://127.0.0.1:1234/v1)",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.0),
                cx,
            )
        });
        let endpoint_model_input = cx.new(|cx| {
            SolarTextInput::new(
                "Default model ID (e.g. llama-3.3-70b-versatile)",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.0),
                cx,
            )
        });
        let endpoint_key_input = cx.new(|cx| {
            SolarTextInput::new(
                "API key (optional — blank for local or $ENV_VAR)",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.0),
                cx,
            )
        });

        cx.observe_window_appearance(window, |this, window, cx| {
            if !this.theme_pinned {
                let next = ThemeMode::from_appearance(window.appearance());
                if this.theme_mode != next {
                    this.apply_theme_mode(next, cx);
                }
            }
        })
        .detach();

        cx.subscribe(&omnibox, |this, _, event: &TextInputEvent, cx| {
            if let TextInputEvent::Submitted(raw) = event {
                this.navigate_to(raw.clone(), cx);
            }
        })
        .detach();

        cx.subscribe(&agent_input, |this, _, event: &TextInputEvent, cx| {
            if let TextInputEvent::Submitted(prompt) = event {
                let trimmed = prompt.trim().to_owned();
                if !trimmed.is_empty() {
                    this.agent_input.update(cx, |input, cx| input.clear(cx));
                    this.start_agent_run(trimmed, cx);
                }
            }
        })
        .detach();

        cx.subscribe(&find_input, |this, _, event: &TextInputEvent, cx| match event {
            TextInputEvent::Changed(query) => {
                this.find_bar.set_query(query.clone());
                this.run_find_in_page(false, cx);
            }
            TextInputEvent::Submitted(query) => {
                this.find_bar.set_query(query.clone());
                this.run_find_in_page(false, cx);
            }
            TextInputEvent::Cancelled => {
                this.close_find_bar(cx);
            }
        })
        .detach();

        cx.subscribe(&custom_args_input, |this, _, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Submitted(_)) {
                this.save_custom_cli_agent(None, cx);
            }
        })
        .detach();

        cx.subscribe(&provider_token_input, |this, _, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Submitted(_)) {
                this.save_editing_provider_token(cx);
            } else if matches!(event, TextInputEvent::Cancelled) {
                this.sidebar.editing_token_provider = None;
                cx.notify();
            }
        })
        .detach();

        cx.subscribe(&custom_model_input, |this, _, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Submitted(_)) {
                this.apply_custom_model_id(cx);
            }
        })
        .detach();

        cx.subscribe(&endpoint_key_input, |this, _, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Submitted(_)) {
                this.save_custom_endpoint(None, cx);
            }
        })
        .detach();

        // Boot out-of-process Chromium Host in background on Tokio
        let scheme_engine = engine.clone();
        let initial_dark = initial_mode == ThemeMode::Dark;
        if should_boot {
            let boot_engine = engine.clone();
            runtime.spawn(async move {
                boot_engine.set_color_scheme(initial_dark).await;
                let _ = boot_engine.boot(ChromiumConfig::default()).await;
            });
        } else {
            runtime.spawn(async move {
                scheme_engine.set_color_scheme(initial_dark).await;
            });
        }

        let (agent_events_tx, mut agent_events_rx) = mpsc::unbounded_channel::<AgentEvent>();
        let mut frame_rx = engine.subscribe_frames();
        let mut download_rx = engine.subscribe_downloads();
        let poll_engine = engine.clone();
        let poll_runtime = Arc::clone(&runtime);
        let viewport_bounds: Arc<Mutex<Option<Bounds<gpui::Pixels>>>> = Arc::new(Mutex::new(None));
        let viewport_scale: Arc<Mutex<f32>> = Arc::new(Mutex::new(2.0));
        let bounds_for_pump = Arc::clone(&viewport_bounds);
        let scale_for_pump = Arc::clone(&viewport_scale);

        // Background pump bridging Tokio frames, CDP tab status, downloads, and AgentEvents into GPUI
        let pump_task = cx.spawn(async move |this, cx| {
            let mut tick: u64 = 0;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(24))
                    .await;
                tick = tick.wrapping_add(1);

                // 1. Check latest BGRA frame from Chromium screencast
                let mut next_frame: Option<Option<Arc<RenderImage>>> = None;
                if frame_rx.has_changed().unwrap_or(false) {
                    let latest = frame_rx.borrow_and_update().clone();
                    next_frame = Some(
                        latest
                            .as_deref()
                            .and_then(viewport_frame_to_render_image),
                    );
                }

                // 2. Drain pending AgentEvents & DownloadEvents
                let mut drained_events = Vec::new();
                while let Ok(ev) = agent_events_rx.try_recv() {
                    drained_events.push(ev);
                }
                let mut drained_downloads = Vec::new();
                while let Ok(dl) = download_rx.try_recv() {
                    drained_downloads.push(dl);
                }

                // 3. Periodically refresh tabs, status, viewport resize (~8/sec) and host health
                let periodic = if tick % 6 == 0 {
                    let eng = poll_engine.clone();
                    let check_health = tick % 180 == 0;
                    let vp_size = bounds_for_pump.lock().ok().and_then(|g| *g).map(|b| {
                        let w: f32 = b.size.width.into();
                        let h: f32 = b.size.height.into();
                        (w.max(360.0) as u32, h.max(240.0) as u32)
                    });
                    let scale = scale_for_pump
                        .lock()
                        .ok()
                        .map(|g| (*g).clamp(1.0, 2.0) as f64)
                        .unwrap_or(2.0);
                    let handle = poll_runtime.spawn(async move {
                        if check_health {
                            let _ = eng.check_host_health_and_recover().await;
                        }
                        if let Some((w, h)) = vp_size {
                            eng.resize_viewport_scaled(w, h, scale).await;
                        }
                        let (tabs, active) = eng.tabs().await;
                        let status = eng.status().await;
                        (tabs, active, status)
                    });
                    handle.await.ok()
                } else {
                    None
                };

                let animate_tick = tick % 6 == 0;
                if next_frame.is_none()
                    && drained_events.is_empty()
                    && drained_downloads.is_empty()
                    && periodic.is_none()
                    && !animate_tick
                {
                    continue;
                }

                let updated = this.update(cx, |this, cx| {
                    let mut dirty = false;
                    if let Some(frame_opt) = next_frame {
                        if let Some(prev) = std::mem::replace(&mut this.current_frame, frame_opt) {
                            cx.drop_image(prev, None);
                        }
                        dirty = true;
                    }
                    if let Some((tabs, active, status)) = periodic {
                        let prev_url = this.current_active_tab().map(|t| t.url.clone());
                        let active_tab_changed = this.active_tab != active;
                        this.tabs = tabs;
                        this.active_tab = active;
                        this.engine_status = status;
                        let new_url = this.current_active_tab().map(|t| t.url.clone());
                        let url_changed = active_tab_changed || prev_url != new_url;
                        if url_changed
                            && let Some(tab) = this.current_active_tab()
                        {
                            let display_url = if tab.url == "solar://newtab" {
                                String::new()
                            } else {
                                tab.url.clone()
                            };
                            this.omnibox
                                .update(cx, |input, cx| input.set_text(display_url, cx));
                        }
                        dirty = true;
                    }
                    if !drained_events.is_empty() {
                        for ev in drained_events {
                            this.apply_agent_event(ev);
                        }
                        dirty = true;
                    }
                    if !drained_downloads.is_empty() {
                        for dl in drained_downloads {
                            this.downloads.apply_event(dl);
                        }
                        dirty = true;
                    }
                    if animate_tick && this.sidebar.running {
                        this.thinking_tick = this.thinking_tick.wrapping_add(1);
                        dirty = true;
                    }
                    if dirty {
                        cx.notify();
                    }
                });

                if updated.is_err() {
                    break;
                }
            }
        });

        let (initial_tabs, initial_active) = runtime.block_on(engine.tabs());
        let initial_status = runtime.block_on(engine.status());

        Self {
            runtime,
            engine,
            focus_handle: cx.focus_handle(),
            viewport_focus: cx.focus_handle(),
            omnibox,
            agent_input,
            find_input,
            custom_name_input,
            custom_bin_input,
            custom_args_input,
            provider_token_input,
            custom_model_input,
            endpoint_name_input,
            endpoint_url_input,
            endpoint_model_input,
            endpoint_key_input,
            theme_mode: initial_mode,
            theme_pinned: forced_theme.is_some(),
            tabs: initial_tabs,
            active_tab: initial_active,
            engine_status: initial_status,
            current_frame: None,
            viewport_bounds,
            viewport_scale,
            bookmarks: BookmarkController::load_default(),
            downloads: DownloadController::default(),
            find_bar: FindBarController::default(),
            sidebar: AgentSidebarState::default(),
            chat_scroll: ScrollHandle::new(),
            thinking_tick: 0,
            run_started_at: None,
            agent_events_tx,
            agent_cancel_tx: None,
            _pump_task: pump_task,
        }
    }

    pub fn open_initial_url(&mut self, url: String, cx: &mut Context<Self>) {
        self.navigate_to(url, cx);
    }

    fn theme(&self) -> SolarTheme {
        SolarTheme::for_mode(self.theme_mode)
    }

    fn current_active_tab(&self) -> Option<&TabInfo> {
        let active_id = self.active_tab?;
        self.tabs.iter().find(|t| t.id == active_id)
    }

    fn is_on_start_page(&self) -> bool {
        self.current_active_tab()
            .map(|t| t.url == "solar://newtab")
            .unwrap_or(true)
    }

    fn apply_agent_event(&mut self, ev: AgentEvent) {
        match ev {
            AgentEvent::Status { message } => {
                self.sidebar.active_mut().items.push(ThreadItem::Notice {
                    text: message,
                    is_error: false,
                });
            }
            AgentEvent::ToolInvoked {
                step,
                name,
                input_preview,
            } => {
                self.sidebar.active_mut().items.push(ThreadItem::Tool {
                    step,
                    name,
                    input_preview,
                    output_preview: None,
                    ok: None,
                });
            }
            AgentEvent::ToolCompleted {
                step,
                name,
                output_preview,
                ok,
            } => {
                let items = &mut self.sidebar.active_mut().items;
                if let Some(ThreadItem::Tool {
                    output_preview: out,
                    ok: status,
                    ..
                }) = items.iter_mut().rev().find(|item| {
                    matches!(item, ThreadItem::Tool { step: s, name: n, output_preview: None, .. } if *s == step && *n == name)
                }) {
                    *out = Some(output_preview);
                    *status = Some(ok);
                } else {
                    items.push(ThreadItem::Tool {
                        step,
                        name,
                        input_preview: String::new(),
                        output_preview: Some(output_preview),
                        ok: Some(ok),
                    });
                }
            }
            AgentEvent::MeterUpdated(meter) => {
                self.sidebar.active_mut().meter = meter;
            }
            AgentEvent::TranscriptPath(path) => {
                self.sidebar.active_mut().transcript_path = Some(path);
            }
            AgentEvent::AssistantDelta { text } => {
                let items = &mut self.sidebar.active_mut().items;
                if let Some(ThreadItem::Assistant {
                    text: existing,
                    timestamp,
                }) = items.last_mut()
                {
                    existing.push_str(&text);
                    *timestamp = Utc::now();
                } else {
                    items.push(ThreadItem::Assistant {
                        text,
                        timestamp: Utc::now(),
                    });
                }
                self.chat_scroll.scroll_to_bottom();
            }
            AgentEvent::AssistantMessage { text, timestamp } => {
                self.sidebar
                    .active_mut()
                    .items
                    .push(ThreadItem::Assistant { text, timestamp });
                self.chat_scroll.scroll_to_bottom();
            }
            AgentEvent::Finished { meter } => {
                self.sidebar.active_mut().meter = meter;
                self.sidebar.running = false;
                self.run_started_at = None;
                self.agent_cancel_tx = None;
                self.chat_scroll.scroll_to_bottom();
            }
            AgentEvent::Error(err) => {
                self.sidebar.active_mut().items.push(ThreadItem::Notice {
                    text: err,
                    is_error: true,
                });
                self.sidebar.running = false;
                self.run_started_at = None;
                self.agent_cancel_tx = None;
                self.chat_scroll.scroll_to_bottom();
            }
        }
    }

    fn navigate_to(&mut self, raw: String, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        let display = raw.clone();
        self.omnibox.update(cx, |input, cx| {
            input.set_text(
                if display == "solar://newtab" {
                    ""
                } else {
                    &display
                },
                cx,
            );
        });
        self.runtime.spawn(async move {
            let _ = engine.navigate_active(&raw).await;
        });
        cx.notify();
    }

    fn open_new_tab(&mut self, url: &str, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        let dest = url.to_owned();
        self.runtime.spawn(async move {
            let _ = engine.open_tab(&dest, true).await;
        });
        cx.notify();
    }

    fn close_tab(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let _ = engine.close_tab(tab_id).await;
        });
        cx.notify();
    }

    fn switch_tab(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let _ = engine.switch_tab(tab_id).await;
        });
        cx.notify();
    }

    fn hibernate_tabs(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let _ = engine.hibernate_background_tabs().await;
        });
        cx.notify();
    }

    fn go_back(&mut self) {
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let _ = engine.go_back().await;
        });
    }

    fn go_forward(&mut self) {
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let _ = engine.go_forward().await;
        });
    }

    fn reload(&mut self) {
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let _ = engine.reload().await;
        });
    }

    fn apply_theme_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        self.theme_mode = mode;
        let theme = self.theme();
        for input in [
            &self.omnibox,
            &self.agent_input,
            &self.find_input,
            &self.custom_name_input,
            &self.custom_bin_input,
            &self.custom_args_input,
            &self.provider_token_input,
            &self.custom_model_input,
            &self.endpoint_name_input,
            &self.endpoint_url_input,
            &self.endpoint_model_input,
            &self.endpoint_key_input,
        ] {
            input.update(cx, |i, cx| {
                i.set_colors(
                    theme.text_primary,
                    theme.text_muted,
                    theme.accent,
                    theme.selection_bg,
                    cx,
                );
            });
        }
        let dark = mode == ThemeMode::Dark;
        let eng = self.engine.clone();
        self.runtime.spawn(async move {
            eng.set_color_scheme(dark).await;
        });
        cx.notify();
    }

    fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        self.theme_pinned = true;
        let next = match self.theme_mode {
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
        };
        self.apply_theme_mode(next, cx);
    }

    fn restart_host(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let _ = engine.restart_host().await;
        });
        cx.notify();
    }

    fn run_find_in_page(&mut self, backwards: bool, cx: &mut Context<Self>) {
        let query = self.find_bar.query.clone();
        let engine = self.engine.clone();
        let rt = Arc::clone(&self.runtime);
        cx.spawn(async move |this, cx| {
            let res = rt
                .spawn(async move { engine.find_in_page(&query, backwards).await })
                .await
                .ok()
                .and_then(Result::ok);
            if let Some((count, found)) = res {
                let _ = this.update(cx, |this, cx| {
                    this.find_bar.update_result(count, found);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn close_find_bar(&mut self, cx: &mut Context<Self>) {
        self.find_bar.close();
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            engine.clear_find_in_page().await;
        });
        cx.notify();
    }

    fn switch_tab_by_index(&mut self, idx: usize, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(idx) {
            self.switch_tab(tab.id, cx);
        }
    }

    fn cycle_tab(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.tabs.len() <= 1 {
            return;
        }
        let cur = self
            .active_tab
            .and_then(|aid| self.tabs.iter().position(|t| t.id == aid))
            .unwrap_or(0);
        let len = self.tabs.len() as isize;
        let next = ((cur as isize + delta).rem_euclid(len)) as usize;
        self.switch_tab_by_index(next, cx);
    }

    /// Detach the active tab into its own window.
    fn detach_active_tab(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.current_active_tab().cloned() else {
            return;
        };
        let url = tab.url.clone();
        let tab_id = tab.id;
        let rt = Arc::clone(&self.runtime);
        let eng = self.engine.clone();
        let bounds = Bounds::centered(None, size(px(1280.0), px(840.0)), cx);

        let current_mode = self.theme_mode;
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_background: WindowBackgroundAppearance::Blurred,
                titlebar: Some(TitlebarOptions {
                    title: Some("Solar".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(16.0), px(15.0))),
                }),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    let mut browser =
                        SolarBrowser::new_detached(rt, eng, Some(current_mode), window, cx);
                    if url != "solar://newtab" {
                        browser.open_initial_url(url, cx);
                    }
                    browser.focus_handle(cx).focus(window, cx);
                    browser
                })
            },
        )
        .detach_and_log_err(cx);
        if self.tabs.len() > 1 {
            self.close_tab(tab_id, cx);
        }
    }

    fn start_agent_run(&mut self, prompt: String, cx: &mut Context<Self>) {
        if self.sidebar.running {
            return;
        }
        self.sidebar.open = true;
        self.sidebar.launcher_open = false;
        self.sidebar.providers_open = false;
        self.sidebar.settings_open = false;
        self.sidebar.running = true;
        self.thinking_tick = 0;
        self.run_started_at = Some(Instant::now());
        self.sidebar.active_mut().items.push(ThreadItem::User {
            text: prompt.clone(),
            timestamp: Utc::now(),
        });
        self.chat_scroll.scroll_to_bottom();

        let (cancel_tx, cancel_rx) = watch::channel(false);
        self.agent_cancel_tx = Some(cancel_tx);

        let config = self.sidebar.active().config.clone();
        let engine = self.engine.clone();
        let tx = self.agent_events_tx.clone();
        self.runtime.spawn(async move {
            let _ = run_agent(prompt, config, engine, tx, cancel_rx).await;
        });
        cx.notify();
    }

    fn stop_agent_run(&mut self, cx: &mut Context<Self>) {
        if let Some(tx) = self.agent_cancel_tx.take() {
            let _ = tx.send(true);
        }
        self.sidebar.running = false;
        self.run_started_at = None;
        cx.notify();
    }

    fn launch_workflow(&mut self, workflow: &WorkflowPreset, cx: &mut Context<Self>) {
        // Respect user-selected external/custom CLI harness (e.g. Claude Code / Antigravity);
        // only auto-select recommended built-in harness when running built-in harnesses.
        if !matches!(
            self.sidebar.active().config.harness,
            HarnessKind::ExternalCli(_) | HarnessKind::CustomCli(_)
        ) {
            self.sidebar.active_mut().config.harness = workflow.recommended_harness.clone();
        }
        self.start_agent_run(workflow.prompt.to_owned(), cx);
    }

    fn toggle_agent_launcher(&mut self, cx: &mut Context<Self>) {
        self.sidebar.launcher_open = !self.sidebar.launcher_open;
        if self.sidebar.launcher_open {
            self.sidebar.settings_open = false;
            self.sidebar.providers_open = false;
            self.sidebar.refresh_detected_clis();
        }
        cx.notify();
    }

    fn toggle_providers_drawer(&mut self, cx: &mut Context<Self>) {
        self.sidebar.providers_open = !self.sidebar.providers_open;
        if self.sidebar.providers_open {
            self.sidebar.launcher_open = false;
            self.sidebar.settings_open = false;
            self.sidebar.refresh_auth_store();
        }
        cx.notify();
    }

    fn spawn_agent_session(
        &mut self,
        harness: HarnessKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stop_agent_run(cx);
        self.sidebar.spawn_thread(harness);
        let handle = self.agent_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    fn save_custom_cli_agent(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let name = self.custom_name_input.read(cx).text();
        let bin = self.custom_bin_input.read(cx).text();
        let args = self.custom_args_input.read(cx).text();
        if self
            .sidebar
            .add_and_spawn_custom_agent(name, bin, args)
            .is_some()
        {
            self.custom_name_input.update(cx, |i, cx| i.clear(cx));
            self.custom_bin_input.update(cx, |i, cx| i.clear(cx));
            self.custom_args_input.update(cx, |i, cx| i.clear(cx));
            if let Some(window) = window {
                let handle = self.agent_input.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
        }
        cx.notify();
    }

    fn select_provider_for_chat(
        &mut self,
        provider: ProviderKind,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        {
            let thread = self.sidebar.active_mut();
            thread.config.provider = provider;
            if provider != ProviderKind::CustomOpenAi {
                thread.config.custom_endpoint = None;
            }
            thread.config.model = provider.default_model().to_owned();
            if matches!(
                thread.config.harness,
                HarnessKind::ExternalCli(_) | HarnessKind::CustomCli(_)
            ) {
                thread.config.harness = HarnessKind::Freehand;
                thread.title = provider.label().to_owned();
            }
        }
        self.sidebar.discovered_models.clear();
        self.sidebar.providers_open = false;
        self.sidebar.editing_token_provider = None;
        if let Some(window) = window {
            let handle = self.agent_input.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    fn select_custom_endpoint(
        &mut self,
        endpoint: CustomOpenAiEndpoint,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        {
            let thread = self.sidebar.active_mut();
            thread.config.provider = ProviderKind::CustomOpenAi;
            thread.config.model = if endpoint.default_model.is_empty() {
                "gpt-4.1".into()
            } else {
                endpoint.default_model.clone()
            };
            thread.config.custom_endpoint = Some(endpoint.clone());
            if matches!(
                thread.config.harness,
                HarnessKind::ExternalCli(_) | HarnessKind::CustomCli(_)
            ) {
                thread.config.harness = HarnessKind::Freehand;
            }
            thread.title = endpoint.name.clone();
        }
        self.sidebar.discovered_models.clear();
        self.sidebar.providers_open = false;
        self.sidebar.custom_endpoint_form_open = false;
        if let Some(window) = window {
            let handle = self.agent_input.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    fn save_custom_endpoint(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let name = self.endpoint_name_input.read(cx).text();
        let url = self.endpoint_url_input.read(cx).text();
        let model = self.endpoint_model_input.read(cx).text();
        let key = self.endpoint_key_input.read(cx).text();
        if let Some(ep) = self.sidebar.add_custom_endpoint(name, url, model, key) {
            self.endpoint_name_input.update(cx, |i, cx| i.clear(cx));
            self.endpoint_url_input.update(cx, |i, cx| i.clear(cx));
            self.endpoint_model_input.update(cx, |i, cx| i.clear(cx));
            self.endpoint_key_input.update(cx, |i, cx| i.clear(cx));
            self.sidebar.oauth_status = Some(format!(
                "Saved OpenAI-compatible endpoint {} ({}).",
                ep.name, ep.base_url
            ));
            self.select_custom_endpoint(ep, window, cx);
        }
    }

    fn prefill_custom_endpoint(
        &mut self,
        name: &str,
        url: &str,
        model: &str,
        key_hint: &str,
        cx: &mut Context<Self>,
    ) {
        self.endpoint_name_input
            .update(cx, |i, cx| i.set_text(name, cx));
        self.endpoint_url_input
            .update(cx, |i, cx| i.set_text(url, cx));
        self.endpoint_model_input
            .update(cx, |i, cx| i.set_text(model, cx));
        self.endpoint_key_input
            .update(cx, |i, cx| i.set_text(key_hint, cx));
        cx.notify();
    }

    fn apply_custom_model_id(&mut self, cx: &mut Context<Self>) {
        let model = self.custom_model_input.read(cx).text().trim().to_owned();
        if !model.is_empty() {
            self.sidebar.active_mut().config.model = model.clone();
            self.custom_model_input.update(cx, |i, cx| i.clear(cx));
            self.sidebar.oauth_status = Some(format!("Selected model: {model}"));
            cx.notify();
        }
    }

    fn fetch_live_models(&mut self, cx: &mut Context<Self>) {
        let cfg = self.sidebar.active().config.clone();
        let (base_url, api_key) = if cfg.provider == ProviderKind::CustomOpenAi
            && let Some(ep) = &cfg.custom_endpoint
        {
            (ep.base_url.clone(), ep.resolve_api_key())
        } else {
            let auth = resolve_provider_auth(cfg.provider);
            let base = auth
                .as_ref()
                .and_then(|a| a.api_base_url.clone())
                .unwrap_or_else(|| cfg.provider.base_url().to_owned());
            let key = auth.map(|a| a.token);
            (base, key)
        };
        if base_url.is_empty() {
            self.sidebar.oauth_status = Some("This provider does not expose a /models endpoint.".into());
            cx.notify();
            return;
        }
        self.sidebar.oauth_status = Some(format!("Fetching models from {base_url}/models…"));
        let rt = Arc::clone(&self.runtime);
        cx.spawn(async move |this, cx| {
            let res = rt
                .spawn(async move { fetch_openai_compatible_models(&base_url, api_key.as_deref()).await })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(models) => {
                        let count = models.len();
                        this.sidebar.discovered_models = models.into_iter().take(24).collect();
                        this.sidebar.oauth_status = Some(format!(
                            "Loaded {count} model(s) from endpoint."
                        ));
                    }
                    Err(err) => {
                        this.sidebar.oauth_status = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn begin_paste_provider_token(
        &mut self,
        provider: ProviderKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.editing_token_provider = Some(provider);
        self.provider_token_input.update(cx, |i, cx| i.clear(cx));
        let handle = self.provider_token_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    fn save_editing_provider_token(&mut self, cx: &mut Context<Self>) {
        let Some(provider) = self.sidebar.editing_token_provider else {
            return;
        };
        let token = self.provider_token_input.read(cx).text();
        if self.sidebar.save_provider_token(provider, token) {
            self.provider_token_input.update(cx, |i, cx| i.clear(cx));
            self.sidebar.editing_token_provider = None;
            self.sidebar.oauth_status = Some(format!(
                "{} connected & saved securely (mode 0600).",
                provider.label()
            ));
            let thread = self.sidebar.active_mut();
            thread.config.provider = provider;
            thread.config.model = provider.default_model().to_owned();
            if matches!(
                thread.config.harness,
                HarnessKind::ExternalCli(_) | HarnessKind::CustomCli(_)
            ) {
                thread.config.harness = HarnessKind::Freehand;
                thread.title = provider.label().to_owned();
            }
        }
        cx.notify();
    }

    fn start_provider_oauth(
        &mut self,
        provider: ProviderKind,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.oauth_status = Some(format!("Starting {} OAuth…", provider.label()));
        let rt = Arc::clone(&self.runtime);
        cx.spawn(async move |this, cx| {
            let launch_res = rt
                .spawn(async move { start_provider_auth(provider).await })
                .await
                .unwrap_or_else(|e| Err(format!("OAuth task failed: {e}")));

            let rx_to_wait = match launch_res {
                Ok(OAuthLaunch::PkceCallback { authorize_url, rx }) => {
                    let _ = this.update(cx, |this, cx| {
                        this.open_new_tab(&authorize_url, cx);
                        this.sidebar.oauth_pending_url = Some(authorize_url.clone());
                        this.sidebar.oauth_status = Some(format!(
                            "Opened {} OAuth in a Solar tab — approve access to connect automatically…",
                            provider.label()
                        ));
                        cx.notify();
                    });
                    Some(rx)
                }
                Ok(OAuthLaunch::DeviceCode {
                    verification_url,
                    user_code,
                    rx,
                }) => {
                    let _ = this.update(cx, |this, cx| {
                        this.open_new_tab(&verification_url, cx);
                        this.sidebar.oauth_pending_url = Some(verification_url.clone());
                        this.sidebar.oauth_status = Some(format!(
                            "{} OAuth opened in a tab · Code: {} — approve to connect automatically…",
                            provider.label(),
                            user_code
                        ));
                        cx.notify();
                    });
                    Some(rx)
                }
                Ok(OAuthLaunch::CliOAuthBridge { record, message }) => {
                    let _ = this.update(cx, |this, cx| {
                        this.sidebar.refresh_auth_store();
                        this.sidebar.editing_token_provider = None;
                        this.sidebar.oauth_pending_url = None;
                        this.sidebar.oauth_status = Some(message.clone());
                        let thread = this.sidebar.active_mut();
                        thread.config.provider = provider;
                        thread.config.model = provider.default_model().to_owned();
                        if matches!(
                            thread.config.harness,
                            HarnessKind::ExternalCli(_) | HarnessKind::CustomCli(_)
                        ) {
                            thread.config.harness = HarnessKind::Freehand;
                            thread.title = provider.label().to_owned();
                        }
                        thread.items.push(ThreadItem::Notice {
                            text: format!(
                                "{} ({}) connected. Ready to chat.",
                                provider.label(),
                                record
                                    .account_label
                                    .as_deref()
                                    .unwrap_or(&record.auth_method)
                            ),
                            is_error: false,
                        });
                        cx.notify();
                    });
                    None
                }
                Ok(OAuthLaunch::WebSignIn { signin_url }) => {
                    let _ = this.update(cx, |this, cx| {
                        this.open_new_tab(&signin_url, cx);
                        this.sidebar.oauth_pending_url = Some(signin_url.clone());
                        this.sidebar.editing_token_provider = Some(provider);
                        this.sidebar.oauth_status = Some(format!(
                            "Opened {} sign-in in a tab. Copy your key/token and paste below.",
                            provider.label()
                        ));
                        this.provider_token_input.update(cx, |i, cx| i.clear(cx));
                        cx.notify();
                    });
                    None
                }
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.sidebar.oauth_status = Some(err);
                        cx.notify();
                    });
                    None
                }
            };

            if let Some(rx) = rx_to_wait {
                let result = rt.spawn(async move { rx.await }).await;
                let _ = this.update(cx, |this, cx| {
                    match result {
                        Ok(Ok(Ok(rec))) => {
                            this.sidebar.refresh_auth_store();
                            this.sidebar.editing_token_provider = None;
                            this.sidebar.oauth_pending_url = None;
                            let via = rec
                                .account_label
                                .as_deref()
                                .unwrap_or(&rec.auth_method);
                            this.sidebar.oauth_status =
                                Some(format!("{} connected via {}!", provider.label(), via));
                            let thread = this.sidebar.active_mut();
                            thread.config.provider = provider;
                            thread.config.model = rec
                                .model_override
                                .clone()
                                .unwrap_or_else(|| provider.default_model().to_owned());
                            if matches!(
                                thread.config.harness,
                                HarnessKind::ExternalCli(_) | HarnessKind::CustomCli(_)
                            ) {
                                thread.config.harness = HarnessKind::Freehand;
                                thread.title = provider.label().to_owned();
                            }
                            thread.items.push(ThreadItem::Notice {
                                text: format!(
                                    "{} OAuth connected ({}). Ready to chat.",
                                    provider.label(),
                                    thread.config.model
                                ),
                                is_error: false,
                            });
                        }
                        Ok(Ok(Err(err))) => {
                            this.sidebar.oauth_status =
                                Some(format!("{} OAuth failed: {err}", provider.label()));
                        }
                        _ => {
                            this.sidebar.oauth_status =
                                Some(format!("{} OAuth session ended.", provider.label()));
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    fn viewport_local_point(&self, window_pos: gpui::Point<gpui::Pixels>) -> Option<(f64, f64)> {
        let bounds = (*self.viewport_bounds.lock().ok()?)?;
        let x: f32 = (window_pos.x - bounds.origin.x).into();
        let y: f32 = (window_pos.y - bounds.origin.y).into();
        if x < 0.0 || y < 0.0 {
            return None;
        }
        Some((x as f64, y as f64))
    }

    fn on_viewport_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.viewport_focus, cx);
        if let Some((x, y)) = self.viewport_local_point(ev.position) {
            let engine = self.engine.clone();
            let button = match ev.button {
                MouseButton::Right => MouseButtonKind::Right,
                MouseButton::Middle => MouseButtonKind::Middle,
                _ => MouseButtonKind::Left,
            };
            let clicks = ev.click_count as i32;
            self.runtime.spawn(async move {
                let _ = engine
                    .dispatch_mouse(MouseEventType::MousePressed, x, y, button, clicks.max(1))
                    .await;
            });
        }
    }

    fn on_viewport_mouse_up(
        &mut self,
        ev: &MouseUpEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if let Some((x, y)) = self.viewport_local_point(ev.position) {
            let engine = self.engine.clone();
            let button = match ev.button {
                MouseButton::Right => MouseButtonKind::Right,
                MouseButton::Middle => MouseButtonKind::Middle,
                _ => MouseButtonKind::Left,
            };
            self.runtime.spawn(async move {
                let _ = engine
                    .dispatch_mouse(MouseEventType::MouseReleased, x, y, button, 1)
                    .await;
            });
        }
    }

    fn on_viewport_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if let Some((x, y)) = self.viewport_local_point(ev.position) {
            let engine = self.engine.clone();
            self.runtime.spawn(async move {
                let _ = engine
                    .dispatch_mouse(MouseEventType::MouseMoved, x, y, MouseButtonKind::None, 0)
                    .await;
            });
        }
    }

    fn on_viewport_scroll(
        &mut self,
        ev: &ScrollEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if let Some((x, y)) = self.viewport_local_point(ev.position) {
            let delta = ev.delta.pixel_delta(px(28.0));
            let dx: f32 = delta.x.into();
            let dy: f32 = delta.y.into();
            let engine = self.engine.clone();
            self.runtime.spawn(async move {
                let _ = engine
                    .dispatch_scroll(x, y, -(dx as f64), -(dy as f64))
                    .await;
            });
        }
    }

    fn on_viewport_key_down(
        &mut self,
        ev: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = ev.keystroke.key.clone();
        let key_char = ev.keystroke.key_char.clone();
        let platform = ev.keystroke.modifiers.platform;
        let alt = ev.keystroke.modifiers.alt;
        let ctrl = ev.keystroke.modifiers.control;
        let shift = ev.keystroke.modifiers.shift;

        // Handle macOS Cmd+V paste directly from system clipboard into Chromium viewport
        if platform && !ctrl && key.eq_ignore_ascii_case("v") {
            if let Some(item) = cx.read_from_clipboard()
                && let Some(text) = item.text()
                && !text.is_empty()
            {
                let engine = self.engine.clone();
                self.runtime.spawn(async move {
                    let _ = engine.insert_text(&text).await;
                });
            }
            return;
        }

        // CDP modifier bitmask: Alt=1, Ctrl=2, Meta=4, Shift=8
        let mut mods = 0;
        if alt {
            mods |= 1;
        }
        if ctrl {
            mods |= 2;
        }
        if platform {
            mods |= 4;
        }
        if shift {
            mods |= 8;
        }

        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let mapped = match key.as_str() {
                "enter" | "return" => "Enter",
                "backspace" => "Backspace",
                "delete" => "Delete",
                "tab" => "Tab",
                "escape" => "Escape",
                "space" => " ",
                "up" => "ArrowUp",
                "down" => "ArrowDown",
                "left" => "ArrowLeft",
                "right" => "ArrowRight",
                "home" => "Home",
                "end" => "End",
                "pageup" => "PageUp",
                "pagedown" => "PageDown",
                other => other,
            };

            // Explicit Chromium editing commands so Backspace/Delete/Cmd+A/X/C/Z work
            // reliably in every <input>, <textarea>, and contenteditable on macOS.
            let commands: Vec<&'static str> = if mapped == "Backspace" {
                if platform {
                    vec!["deleteToBeginningOfLine"]
                } else if alt {
                    vec!["deleteWordBackward"]
                } else {
                    vec!["deleteBackward"]
                }
            } else if mapped == "Delete" {
                if alt {
                    vec!["deleteWordForward"]
                } else {
                    vec!["deleteForward"]
                }
            } else if platform && !ctrl {
                match key.to_ascii_lowercase().as_str() {
                    "a" => vec!["selectAll"],
                    "c" => vec!["copy"],
                    "x" => vec!["cut"],
                    "z" if shift => vec!["redo"],
                    "z" => vec!["undo"],
                    _ => vec![],
                }
            } else {
                vec![]
            };

            let effective_text = if mapped == " " {
                Some(" ")
            } else if matches!(
                mapped,
                "Backspace"
                    | "Delete"
                    | "Tab"
                    | "Escape"
                    | "ArrowUp"
                    | "ArrowDown"
                    | "ArrowLeft"
                    | "ArrowRight"
                    | "Home"
                    | "End"
                    | "PageUp"
                    | "PageDown"
            ) || !commands.is_empty()
            {
                None
            } else {
                key_char.as_deref()
            };

            let _ = engine
                .dispatch_key_with_commands(mapped, effective_text, mods, &commands)
                .await;
        });
    }

    // Keyboard action handlers
    fn action_focus_omnibox(
        &mut self,
        _: &FocusOmnibox,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let handle = self.omnibox.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.omnibox.update(cx, |i, cx| i.select_all_text(cx));
    }

    fn action_new_tab(&mut self, _: &NewTab, _window: &mut Window, cx: &mut Context<Self>) {
        self.open_new_tab("solar://newtab", cx);
    }

    fn action_close_tab(&mut self, _: &CloseTab, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(active) = self.active_tab {
            self.close_tab(active, cx);
        }
    }

    fn action_next_tab(&mut self, _: &NextTab, _window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_tab(1, cx);
    }

    fn action_prev_tab(&mut self, _: &PrevTab, _window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_tab(-1, cx);
    }

    fn action_detach_tab(
        &mut self,
        _: &DetachActiveTab,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.detach_active_tab(cx);
    }

    fn action_switch_tab_1(&mut self, _: &SwitchTab1, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab_by_index(0, cx);
    }
    fn action_switch_tab_2(&mut self, _: &SwitchTab2, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab_by_index(1, cx);
    }
    fn action_switch_tab_3(&mut self, _: &SwitchTab3, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab_by_index(2, cx);
    }
    fn action_switch_tab_4(&mut self, _: &SwitchTab4, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab_by_index(3, cx);
    }
    fn action_switch_tab_5(&mut self, _: &SwitchTab5, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab_by_index(4, cx);
    }
    fn action_switch_tab_6(&mut self, _: &SwitchTab6, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab_by_index(5, cx);
    }
    fn action_switch_tab_7(&mut self, _: &SwitchTab7, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab_by_index(6, cx);
    }
    fn action_switch_tab_8(&mut self, _: &SwitchTab8, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab_by_index(7, cx);
    }
    fn action_switch_tab_9(&mut self, _: &SwitchTab9, _: &mut Window, cx: &mut Context<Self>) {
        let last = self.tabs.len().saturating_sub(1);
        self.switch_tab_by_index(last, cx);
    }

    fn action_find_in_page(
        &mut self,
        _: &FindInPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.find_bar.open();
        let handle = self.find_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.find_input.update(cx, |i, cx| i.select_all_text(cx));
        cx.notify();
    }

    fn action_find_next(&mut self, _: &FindNext, _window: &mut Window, cx: &mut Context<Self>) {
        if self.find_bar.open {
            self.run_find_in_page(false, cx);
        }
    }

    fn action_find_previous(
        &mut self,
        _: &FindPrevious,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.find_bar.open {
            self.run_find_in_page(true, cx);
        }
    }

    fn action_bookmark_active(
        &mut self,
        _: &BookmarkActiveTab,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.current_active_tab().cloned() {
            self.bookmarks.toggle(&tab.title, &tab.url);
            cx.notify();
        }
    }

    fn action_toggle_bookmarks_bar(
        &mut self,
        _: &ToggleBookmarksBar,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bookmarks.toggle_bar();
        cx.notify();
    }

    fn action_toggle_downloads(
        &mut self,
        _: &ToggleDownloads,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.downloads.toggle_panel();
        cx.notify();
    }

    fn action_reload(&mut self, _: &ReloadTab, _window: &mut Window, _cx: &mut Context<Self>) {
        self.reload();
    }

    fn action_back(&mut self, _: &NavigateBack, _window: &mut Window, _cx: &mut Context<Self>) {
        self.go_back();
    }

    fn action_forward(
        &mut self,
        _: &NavigateForward,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.go_forward();
    }

    fn action_toggle_sidebar(
        &mut self,
        _: &ToggleSidebar,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.open = !self.sidebar.open;
        cx.notify();
    }

    fn action_toggle_theme(
        &mut self,
        _: &ToggleTheme,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_theme(cx);
    }

    fn action_quit(&mut self, _: &QuitApp, _window: &mut Window, cx: &mut Context<Self>) {
        cx.quit();
    }

    /// Unified translucent Liquid Glass tab bar sitting over macOS vibrancy.
    fn render_tab_bar(&self, theme: SolarTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = self.tabs.clone();
        let active_tab = self.active_tab;
        let bg_count = tabs
            .iter()
            .filter(|t| Some(t.id) != active_tab && t.target_id.is_some())
            .count();

        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(40.0))
            .w_full()
            .pl(px(80.0)) // Reserve space for macOS traffic lights
            .pr(px(12.0))
            .pt(px(2.0))
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_1()
                    .gap(px(4.0))
                    .overflow_hidden()
                    .children(tabs.into_iter().map(|tab| {
                        let is_active = Some(tab.id) == active_tab;
                        let tab_id = tab.id;
                        let label: String = tab.title.chars().take(24).collect();

                        let mut pill = div()
                            .id(("tab", tab.id.0.as_u128() as usize))
                            .flex()
                            .flex_row()
                            .items_center()
                            .h(px(28.0))
                            .min_w(px(100.0))
                            .max_w(px(210.0))
                            .pl(px(11.0))
                            .pr(px(6.0))
                            .gap(px(6.0))
                            .rounded(theme.radius_pill())
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.switch_tab(tab_id, cx);
                            }));

                        pill = if is_active {
                            pill.bg(theme.glass_pill_bg())
                                .border_1()
                                .border_color(theme.border_strong)
                                .shadow(theme.glass_pill_shadow())
                        } else {
                            pill.hover(|s| s.bg(theme.hover_bg))
                        };

                        pill = pill
                            .when(tab.is_loading, |el| {
                                el.child(div().size(px(5.0)).rounded_full().bg(theme.accent))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .overflow_hidden()
                                    .text_size(px(12.0))
                                    .text_color(if is_active {
                                        theme.text_primary
                                    } else {
                                        theme.text_secondary
                                    })
                                    .child(label),
                            )
                            .child(
                                div()
                                    .id(("close-tab", tab.id.0.as_u128() as usize))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(18.0))
                                    .rounded(theme.radius_pill())
                                    .hover(|s| s.bg(theme.hover_bg))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.close_tab(tab_id, cx);
                                    }))
                                    .child(icon_element(ICON_CLOSE, theme.text_muted, 10.5)),
                            );

                        pill
                    }))
                    .child(icon_btn(
                        "new-tab-btn",
                        ICON_PLUS,
                        theme,
                        cx.listener(|this, _, _, cx| this.open_new_tab("solar://newtab", cx)),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.0))
                            .px(px(4.0))
                            .py(px(2.0))
                            .rounded(theme.radius_pill())
                            .bg(theme.input_bg)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .when(bg_count > 0, |el| {
                                el.child(icon_btn(
                                    "hibernate-btn",
                                    ICON_HIBERNATE,
                                    theme,
                                    cx.listener(|this, _, _, cx| this.hibernate_tabs(cx)),
                                ))
                            })
                            .when(self.tabs.len() > 1, |el| {
                                el.child(icon_btn(
                                    "detach-tab-btn",
                                    ICON_DETACH,
                                    theme,
                                    cx.listener(|this, _, _, cx| this.detach_active_tab(cx)),
                                ))
                            })
                            .child(icon_btn_tinted(
                                "bookmarks-bar-btn",
                                ICON_BOOKMARKS,
                                if self.bookmarks.bar_visible {
                                    theme.accent
                                } else {
                                    theme.control_tint()
                                },
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.bookmarks.toggle_bar();
                                    cx.notify();
                                }),
                            ))
                            .child(icon_btn_tinted(
                                "downloads-btn",
                                ICON_DOWNLOAD,
                                if self.downloads.active_count() > 0 || self.downloads.panel_open {
                                    theme.accent
                                } else {
                                    theme.control_tint()
                                },
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.downloads.toggle_panel();
                                    cx.notify();
                                }),
                            ))
                            .child(icon_btn(
                                "theme-toggle-btn",
                                if self.theme_mode == ThemeMode::Dark {
                                    ICON_SUN
                                } else {
                                    ICON_MOON
                                },
                                theme,
                                cx.listener(|this, _, _, cx| this.toggle_theme(cx)),
                            )),
                    )
                    .child(agent_toggle_btn(
                        theme,
                        self.sidebar.open,
                        self.sidebar.running,
                        cx,
                    )),
            )
    }

    /// Minimalist Liquid Glass toolbar: grouped navigation capsule + centered glass omnibox.
    fn render_toolbar(
        &self,
        theme: SolarTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let connected = self.engine_status.connected;
        let on_start = self.is_on_start_page();
        let omnibox_focused = self.omnibox.read(cx).focus_handle(cx).is_focused(window);
        let active_url = self
            .current_active_tab()
            .map(|t| t.url.clone())
            .unwrap_or_default();
        let active_bookmarked = !on_start && self.bookmarks.is_bookmarked(&active_url);

        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(42.0))
            .w_full()
            .px(px(12.0))
            .pb(px(4.0))
            .gap(px(10.0))
            // Navigation capsule cluster
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(1.0))
                    .px(px(4.0))
                    .py(px(2.0))
                    .rounded(theme.radius_pill())
                    .bg(theme.input_bg)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .child(nav_btn(
                        "nav-back",
                        ICON_BACK,
                        theme,
                        cx.listener(|this, _, _, _| this.go_back()),
                    ))
                    .child(nav_btn(
                        "nav-fwd",
                        ICON_FORWARD,
                        theme,
                        cx.listener(|this, _, _, _| this.go_forward()),
                    ))
                    .child(nav_btn(
                        "nav-reload",
                        ICON_RELOAD,
                        theme,
                        cx.listener(|this, _, _, _| this.reload()),
                    ))
                    .child(nav_btn(
                        "nav-home",
                        ICON_HOME,
                        theme,
                        cx.listener(|this, _, _, cx| this.navigate_to("solar://newtab".into(), cx)),
                    )),
            )
            // Centered Liquid Glass omnibox capsule
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .flex_1()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .flex_1()
                            .max_w(px(620.0))
                            .h(px(32.0))
                            .pl(px(12.0))
                            .pr(px(8.0))
                            .gap(px(8.0))
                            .rounded(theme.radius_pill())
                            .bg(theme.glass_pill_bg())
                            .shadow(theme.glass_pill_shadow())
                            .border_1()
                            .border_color(if omnibox_focused {
                                theme.accent
                            } else {
                                theme.border_strong
                            })
                            .child(if on_start {
                                icon_element(ICON_SEARCH, theme.text_muted, 13.0).into_any_element()
                            } else {
                                icon_element(
                                    ICON_LOCK,
                                    if active_url.starts_with("https://") {
                                        theme.success
                                    } else {
                                        theme.text_muted
                                    },
                                    13.0,
                                )
                                .into_any_element()
                            })
                            .child(div().flex_1().child(self.omnibox.clone()))
                            .when(!on_start, |el| {
                                el.child(
                                    div()
                                        .id("bookmark-star-btn")
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .size(px(22.0))
                                        .rounded(theme.radius_pill())
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.hover_bg))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(tab) = this.current_active_tab().cloned() {
                                                this.bookmarks.toggle(&tab.title, &tab.url);
                                                cx.notify();
                                            }
                                        }))
                                        .child(icon_element(
                                            ICON_STAR,
                                            if active_bookmarked {
                                                theme.accent
                                            } else {
                                                theme.text_muted
                                            },
                                            13.0,
                                        )),
                                )
                            }),
                    ),
            )
            // Quiet right balance slot (shows status pill only when booting or offline)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .min_w(px(116.0))
                    .child(if !connected {
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(theme.radius_pill())
                            .bg(theme.input_bg)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .child(div().size(px(5.0)).rounded_full().bg(
                                if self.engine_status.error.is_some() {
                                    theme.danger
                                } else {
                                    theme.accent
                                },
                            ))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child(if self.engine_status.error.is_some() {
                                        "Offline"
                                    } else {
                                        "Starting…"
                                    }),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .px(px(8.0))
                            .child(div().size(px(5.0)).rounded_full().bg(theme.success))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child("Ready"),
                            )
                            .into_any_element()
                    }),
            )
    }

    fn render_bookmarks_bar(&self, theme: SolarTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let items = self.bookmarks.items().to_vec();
        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(30.0))
            .w_full()
            .px(px(14.0))
            .pb(px(4.0))
            .gap(px(4.0))
            .overflow_hidden()
            .children(items.into_iter().enumerate().map(|(idx, bm)| {
                let url = bm.url.clone();
                div()
                    .id(("bm-bar-item", idx))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .px(px(9.0))
                    .py(px(3.0))
                    .rounded(theme.radius_pill())
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .text_color(theme.text_secondary)
                    .hover(|s| s.bg(theme.hover_bg).text_color(theme.text_primary))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.navigate_to(url.clone(), cx);
                    }))
                    .child(icon_element(ICON_STAR, theme.text_muted, 11.0))
                    .child(bm.title)
            }))
    }

    fn render_find_bar(&self, theme: SolarTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.find_bar.status_label();
        div()
            .id("find-bar-overlay")
            .absolute()
            .top(px(14.0))
            .right(px(16.0))
            .flex()
            .flex_row()
            .items_center()
            .w(px(336.0))
            .h(px(38.0))
            .px(px(12.0))
            .gap(px(6.0))
            .rounded(theme.radius_pill())
            .bg(theme.overlay_glass)
            .border_1()
            .border_color(theme.border_strong)
            .shadow(theme.glass_popover_shadow())
            .child(icon_element(ICON_SEARCH, theme.text_muted, 13.0))
            .child(div().flex_1().child(self.find_input.clone()))
            .when(!status.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(if self.find_bar.found {
                            theme.text_secondary
                        } else {
                            theme.danger
                        })
                        .child(status),
                )
            })
            .child(icon_btn(
                "find-prev-btn",
                ICON_CHEVRON_UP,
                theme,
                cx.listener(|this, _, _, cx| this.run_find_in_page(true, cx)),
            ))
            .child(icon_btn(
                "find-next-btn",
                ICON_CHEVRON_DOWN,
                theme,
                cx.listener(|this, _, _, cx| this.run_find_in_page(false, cx)),
            ))
            .child(icon_btn(
                "find-close-btn",
                ICON_CLOSE,
                theme,
                cx.listener(|this, _, _, cx| this.close_find_bar(cx)),
            ))
    }

    fn render_downloads_popover(
        &self,
        theme: SolarTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let items = self.downloads.items().to_vec();
        div()
            .id("downloads-popover")
            .absolute()
            .top(px(14.0))
            .right(px(16.0))
            .flex()
            .flex_col()
            .w(px(340.0))
            .max_h(px(360.0))
            .rounded(theme.radius_xl())
            .bg(theme.overlay_glass)
            .border_1()
            .border_color(theme.border_strong)
            .shadow(theme.glass_popover_shadow())
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(14.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(7.0))
                            .child(icon_element(ICON_DOWNLOAD, theme.accent, 14.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme.text_primary)
                                    .child("Downloads"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .when(!items.is_empty(), |el| {
                                el.child(
                                    div()
                                        .id("clear-downloads-btn")
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(theme.radius_pill())
                                        .cursor_pointer()
                                        .text_size(px(11.0))
                                        .text_color(theme.text_secondary)
                                        .hover(|s| {
                                            s.bg(theme.hover_bg).text_color(theme.text_primary)
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.downloads.clear_completed();
                                            cx.notify();
                                        }))
                                        .child("Clear"),
                                )
                            })
                            .child(icon_btn(
                                "close-downloads-btn",
                                ICON_CLOSE,
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.downloads.panel_open = false;
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            .child(if items.is_empty() {
                div()
                    .p(px(18.0))
                    .text_size(px(12.0))
                    .text_color(theme.text_muted)
                    .child(format!(
                        "No downloads yet. Files save to {}",
                        self.downloads.download_dir.display()
                    ))
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .p(px(8.0))
                    .gap(px(4.0))
                    .children(items.into_iter().enumerate().map(|(idx, dl)| {
                        let guid = dl.guid.clone();
                        let label = dl.progress_label();
                        let status_color = match dl.state {
                            DownloadState::Completed => theme.success,
                            DownloadState::Cancelled => theme.danger,
                            DownloadState::InProgress => theme.accent,
                        };
                        div()
                            .id(("dl-item", idx))
                            .flex()
                            .flex_col()
                            .px(px(10.0))
                            .py(px(8.0))
                            .gap(px(2.0))
                            .rounded(theme.radius_md())
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.hover_bg))
                            .on_click(cx.listener(move |this, _, _, _| {
                                this.downloads.reveal_in_finder(&guid);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme.text_primary)
                                            .child(dl.filename),
                                    )
                                    .child(div().size(px(6.0)).rounded_full().bg(status_color)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child(label),
                            )
                    }))
                    .into_any_element()
            })
    }

    /// Minimalist Apple-HIG Start Page: serene centered composition, Liquid Glass search pill,
    /// clean monogram Favorites, and restrained workflow shortcuts.
    fn render_start_page(&self, theme: SolarTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let workflows = builtin_workflows();
        let bookmarks = self.bookmarks.items().to_vec();
        let engine_ver = self.engine_status.browser_version.clone();
        let connected = self.engine_status.connected;

        div()
            .id("start-page")
            .flex()
            .flex_col()
            .items_center()
            .size_full()
            .overflow_y_scroll()
            .bg(theme.viewport_bg)
            .px(px(36.0))
            .py(px(48.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(720.0))
                    .gap(px(32.0))
                    // Centered minimal Solar identity + Liquid Glass search trigger
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(18.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(12.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .size(px(42.0))
                                            .rounded(theme.radius_lg())
                                            .bg(theme.glass_pill_bg())
                                            .border_1()
                                            .border_color(theme.border_strong)
                                            .shadow(theme.glass_pill_shadow())
                                            .child(icon_element(ICON_SUN, theme.accent, 20.0)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(28.0))
                                            .text_color(theme.text_primary)
                                            .child("Solar"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("start-search-trigger")
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .w_full()
                                    .max_w(px(540.0))
                                    .h(px(44.0))
                                    .px(px(16.0))
                                    .rounded(theme.radius_pill())
                                    .cursor_pointer()
                                    .bg(theme.glass_pill_bg())
                                    .border_1()
                                    .border_color(theme.border_strong)
                                    .shadow(theme.glass_pill_shadow())
                                    .hover(|s| s.border_color(theme.accent))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let handle = this.omnibox.read(cx).focus_handle(cx);
                                        window.focus(&handle, cx);
                                        this.omnibox.update(cx, |i, cx| i.select_all_text(cx));
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(10.0))
                                            .child(icon_element(ICON_SEARCH, theme.text_muted, 15.0))
                                            .child(
                                                div()
                                                    .text_size(px(13.5))
                                                    .text_color(theme.text_muted)
                                                    .child("Search or enter website…"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded(theme.radius_xs())
                                            .bg(theme.input_bg)
                                            .border_1()
                                            .border_color(theme.border_subtle)
                                            .text_size(px(10.5))
                                            .text_color(theme.text_muted)
                                            .child("⌘L"),
                                    ),
                            ),
                    )
                    // Favorites — crisp 3-up monogram tiles
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme.text_muted)
                                    .child("Favorites"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .gap(px(10.0))
                                    .children(bookmarks.into_iter().enumerate().map(|(idx, bm)| {
                                        let url = bm.url.clone();
                                        let initial = bm
                                            .title
                                            .chars()
                                            .next()
                                            .map(|c| c.to_uppercase().to_string())
                                            .unwrap_or_else(|| "S".into());
                                        div()
                                            .id(("bookmark", idx))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .w(px(232.0))
                                            .p(px(11.0))
                                            .gap(px(11.0))
                                            .rounded(theme.radius_lg())
                                            .cursor_pointer()
                                            .bg(theme.card_bg)
                                            .border_1()
                                            .border_color(theme.border)
                                            .hover(|s| {
                                                s.bg(theme.hover_bg)
                                                    .border_color(theme.border_strong)
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.navigate_to(url.clone(), cx);
                                            }))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .size(px(32.0))
                                                    .rounded(theme.radius_md())
                                                    .bg(theme.input_bg)
                                                    .border_1()
                                                    .border_color(theme.border_subtle)
                                                    .text_size(px(13.0))
                                                    .text_color(theme.text_primary)
                                                    .child(initial),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .flex_1()
                                                    .overflow_hidden()
                                                    .gap(px(1.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(13.0))
                                                            .text_color(theme.text_primary)
                                                            .child(bm.title),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.0))
                                                            .text_color(theme.text_muted)
                                                            .child(bm.domain),
                                                    ),
                                            )
                                    })),
                            ),
                    )
                    // Agent Workflows — restrained 2-up action cards
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme.text_muted)
                                    .child("Workflows"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .gap(px(10.0))
                                    .children(workflows.into_iter().enumerate().map(|(idx, wf)| {
                                        let wf_clone = wf.clone();
                                        div()
                                            .id(("start-wf", idx))
                                            .flex()
                                            .flex_row()
                                            .items_start()
                                            .w(px(354.0))
                                            .p(px(13.0))
                                            .gap(px(11.0))
                                            .rounded(theme.radius_lg())
                                            .cursor_pointer()
                                            .bg(theme.card_bg)
                                            .border_1()
                                            .border_color(theme.border)
                                            .hover(|s| {
                                                s.bg(theme.hover_bg)
                                                    .border_color(theme.border_strong)
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.launch_workflow(&wf_clone, cx);
                                            }))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .size(px(28.0))
                                                    .rounded(theme.radius_sm())
                                                    .bg(theme.accent_soft)
                                                    .child(icon_element(
                                                        ICON_AGENT,
                                                        theme.accent,
                                                        13.0,
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .flex_1()
                                                    .gap(px(2.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(13.0))
                                                            .text_color(theme.text_primary)
                                                            .child(wf.title),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.5))
                                                            .text_color(theme.text_secondary)
                                                            .child(wf.subtitle),
                                                    ),
                                            )
                                    })),
                            ),
                    )
                    // Whisper-quiet status footer
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .pt(px(8.0))
                            .gap(px(8.0))
                            .child(div().size(px(5.0)).rounded_full().bg(if connected {
                                theme.success
                            } else if self.engine_status.error.is_some() {
                                theme.danger
                            } else {
                                theme.accent
                            }))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child(engine_ver),
                            )
                            .when_some(self.engine_status.error.clone(), |el, _| {
                                el.child(
                                    div()
                                        .id("restart-host-start-btn")
                                        .px(px(9.0))
                                        .py(px(3.0))
                                        .rounded(theme.radius_pill())
                                        .cursor_pointer()
                                        .bg(theme.card_bg)
                                        .border_1()
                                        .border_color(theme.border_strong)
                                        .text_size(px(11.0))
                                        .text_color(theme.text_primary)
                                        .hover(|s| s.bg(theme.hover_bg))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.restart_host(cx);
                                        }))
                                        .child("Restart Host"),
                                )
                            }),
                    ),
            )
    }

    fn render_viewport(&self, theme: SolarTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let on_start = self.is_on_start_page();
        let frame = self.current_frame.clone();
        let bounds_observer = ViewportBoundsObserver {
            shared_bounds: Arc::clone(&self.viewport_bounds),
            shared_scale: Arc::clone(&self.viewport_scale),
        };

        div()
            .id("browser-viewport")
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .size_full()
            .rounded(theme.radius_xl())
            .overflow_hidden()
            .bg(theme.viewport_bg)
            .border_1()
            .border_color(theme.border)
            .shadow(theme.glass_panel_shadow())
            .track_focus(&self.viewport_focus)
            .when(!on_start, |el| {
                el.on_mouse_down(MouseButton::Left, cx.listener(Self::on_viewport_mouse_down))
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::on_viewport_mouse_down))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_viewport_mouse_up))
                    .on_mouse_up(MouseButton::Right, cx.listener(Self::on_viewport_mouse_up))
                    .on_mouse_move(cx.listener(Self::on_viewport_mouse_move))
                    .on_scroll(cx.listener(Self::on_viewport_scroll))
                    .on_key_down(cx.listener(Self::on_viewport_key_down))
            })
            .child(div().absolute().inset_0().child(bounds_observer))
            .child(if on_start {
                self.render_start_page(theme, cx).into_any_element()
            } else if let Some(render_img) = frame {
                img(render_img)
                    .size_full()
                    .rounded(theme.radius_xl())
                    .object_fit(gpui::ObjectFit::Fill)
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .text_color(theme.text_primary)
                            .child(if self.engine_status.error.is_some() {
                                "Chromium host disconnected"
                            } else {
                                "Loading page…"
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_muted)
                            .child(
                                self.current_active_tab()
                                    .map(|t| t.url.clone())
                                    .unwrap_or_default(),
                            ),
                    )
                    .when(self.engine_status.error.is_some(), |el| {
                        el.child(
                            div()
                                .id("restart-host-vp-btn")
                                .px(px(14.0))
                                .py(px(7.0))
                                .rounded(theme.radius_pill())
                                .cursor_pointer()
                                .bg(theme.accent)
                                .text_size(px(12.0))
                                .text_color(theme.accent_ink)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.restart_host(cx);
                                }))
                                .child("Restart Chromium Host"),
                        )
                    })
                    .into_any_element()
            })
            .when(self.find_bar.open, |el| {
                el.child(self.render_find_bar(theme, cx))
            })
            .when(self.downloads.panel_open && !self.find_bar.open, |el| {
                el.child(self.render_downloads_popover(theme, cx))
            })
    }

    /// Floating Liquid Glass Agent Inspector: chat-first interface with `+` Agent Launcher,
    /// custom CLI tool builder, and built-in OAuth / AI Provider sign-in.
    fn render_agent_sidebar(&self, theme: SolarTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let active_thread = self.sidebar.active();
        let active_harness = active_thread.config.harness.clone();
        let active_provider = active_thread.config.provider;
        let active_model = active_thread.config.model.clone();
        let include_tab_ctx = active_thread.config.include_active_tab_context;
        let settings_open = self.sidebar.settings_open;
        let launcher_open = self.sidebar.launcher_open;
        let providers_open = self.sidebar.providers_open;
        let any_drawer_open = launcher_open || providers_open || settings_open;
        let custom_form_open = self.sidebar.custom_form_open;
        let workflows = builtin_workflows();
        let meter = &active_thread.meter;
        let compact_meter = format!(
            "{} steps · {} tok · ${:.3}",
            meter.steps,
            meter.input_tokens + meter.output_tokens,
            meter.estimated_cost_usd
        );

        let header_subtitle = match &active_harness {
            HarnessKind::ExternalCli(cli) => format!("{} · CLI", cli.label()),
            HarnessKind::CustomCli(c) => format!("{} · Custom CLI", c.name),
            HarnessKind::Freehand | HarnessKind::BrowserAgent => {
                let short_model = active_model
                    .rsplit('/')
                    .next()
                    .unwrap_or(&active_model);
                let prov_name = active_thread
                    .config
                    .custom_endpoint
                    .as_ref()
                    .map(|e| e.name.as_str())
                    .unwrap_or_else(|| active_provider.label());
                format!("{prov_name} · {short_model}")
            }
        };

        let installed_clis: Vec<_> = self
            .sidebar
            .detected_clis
            .iter()
            .filter(|c| c.is_installed())
            .cloned()
            .collect();

        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(400.0))
            .h_full()
            .min_h_0()
            .rounded(theme.radius_xl())
            .overflow_hidden()
            .bg(theme.sidebar_glass)
            .border_1()
            .border_color(theme.border)
            .shadow(theme.glass_panel_shadow())
            // Minimal Inspector Header
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .h(px(48.0))
                    .px(px(14.0))
                    .gap(px(8.0))
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .id("agent-header-subtitle-btn")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_providers_drawer(cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(24.0))
                                    .rounded(theme.radius_sm())
                                    .bg(theme.accent_soft)
                                    .child(icon_element(ICON_AGENT, theme.accent, 13.0)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(theme.text_primary)
                                            .child("Solar Agents"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(5.0))
                                            .child(
                                                div()
                                                    .size(px(5.5))
                                                    .rounded_full()
                                                    .bg(if self.sidebar.running {
                                                        theme.accent
                                                    } else {
                                                        theme.success
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .text_color(theme.text_muted)
                                                    .child(header_subtitle),
                                            ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.0))
                            .child(icon_btn_tinted(
                                "launch-agent-btn",
                                ICON_PLUS,
                                if launcher_open {
                                    theme.accent
                                } else {
                                    theme.control_tint()
                                },
                                theme,
                                cx.listener(|this, _, _, cx| this.toggle_agent_launcher(cx)),
                            ))
                            .child(icon_btn_tinted(
                                "toggle-providers-btn",
                                ICON_KEY,
                                if providers_open {
                                    theme.accent
                                } else {
                                    theme.control_tint()
                                },
                                theme,
                                cx.listener(|this, _, _, cx| this.toggle_providers_drawer(cx)),
                            ))
                            .child(icon_btn_tinted(
                                "toggle-agent-settings-btn",
                                ICON_SLIDERS,
                                if settings_open {
                                    theme.accent
                                } else {
                                    theme.control_tint()
                                },
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.sidebar.settings_open = !this.sidebar.settings_open;
                                    if this.sidebar.settings_open {
                                        this.sidebar.launcher_open = false;
                                        this.sidebar.providers_open = false;
                                    }
                                    cx.notify();
                                }),
                            ))
                            .child(icon_btn(
                                "close-sidebar-btn",
                                ICON_CLOSE,
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.sidebar.open = false;
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            // Multi-Thread Session Strip (when > 1 agent threads are open)
            .when(self.sidebar.threads.len() > 1, |el| {
                let active_idx = self.sidebar.active_thread;
                let total_threads = self.sidebar.threads.len();
                el.child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .flex_shrink_0()
                        .items_center()
                        .px(px(12.0))
                        .py(px(8.0))
                        .gap(px(6.0))
                        .border_b_1()
                        .border_color(theme.border_subtle)
                        .children(self.sidebar.threads.iter().enumerate().map(|(idx, th)| {
                            let is_active = idx == active_idx;
                            let mut pill = div()
                                .id(("agent-thread-pill", idx))
                                .flex()
                                .flex_row()
                                .flex_shrink_0()
                                .items_center()
                                .gap(px(6.0))
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(theme.radius_pill())
                                .cursor_pointer()
                                .text_size(px(10.5))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.sidebar.switch_thread(idx);
                                    this.chat_scroll.scroll_to_bottom();
                                    cx.notify();
                                }));
                            pill = if is_active {
                                pill.bg(theme.glass_pill_bg())
                                    .border_1()
                                    .border_color(theme.border_strong)
                                    .text_color(theme.text_primary)
                            } else {
                                pill.text_color(theme.text_muted)
                                    .hover(|s| s.bg(theme.hover_bg).text_color(theme.text_primary))
                            };
                            pill.child(th.title.clone()).when(total_threads > 1, |el| {
                                el.child(
                                    div()
                                        .id(("close-thread-btn", idx))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .size(px(14.0))
                                        .rounded_full()
                                        .hover(|s| s.bg(theme.hover_bg))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.sidebar.close_thread(idx);
                                            cx.notify();
                                        }))
                                        .child(icon_element(ICON_CLOSE, theme.text_muted, 9.0)),
                                )
                            })
                        })),
                )
            })
            // `+` Launch Agent Sheet (full-height scrollable — never crowds the chat below)
            .when(launcher_open, |el| {
                let custom_agents = self.sidebar.custom_store.agents().to_vec();
                el.child(
                    div()
                        .id("agent-launcher-drawer")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(14.0))
                        .py(px(14.0))
                        .gap(px(14.0))
                        .bg(theme.input_bg)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(theme.text_primary)
                                        .child("Launch Agent Session"),
                                )
                                .child(
                                    div()
                                        .id("close-launcher-sheet-btn")
                                        .px(px(9.0))
                                        .py(px(3.0))
                                        .rounded(theme.radius_pill())
                                        .cursor_pointer()
                                        .bg(theme.card_bg)
                                        .border_1()
                                        .border_color(theme.border)
                                        .text_size(px(10.5))
                                        .text_color(theme.text_secondary)
                                        .hover(|s| s.bg(theme.hover_bg))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.sidebar.launcher_open = false;
                                            cx.notify();
                                        }))
                                        .child("Back to Chat"),
                                ),
                        )
                        // Section 1: Installed CLI Harnesses
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(theme.text_muted)
                                        .child("LAUNCH CLI HARNESS"),
                                )
                                .children(self.sidebar.detected_clis.iter().enumerate().map(
                                    |(idx, det)| {
                                        let kind = det.kind;
                                        let installed = det.is_installed();
                                        div()
                                            .id(("launch-cli-row", idx))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .px(px(10.0))
                                            .py(px(7.0))
                                            .rounded(theme.radius_md())
                                            .cursor_pointer()
                                            .bg(theme.card_bg)
                                            .border_1()
                                            .border_color(theme.border_subtle)
                                            .hover(|s| {
                                                s.bg(theme.hover_bg)
                                                    .border_color(theme.border_strong)
                                            })
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.spawn_agent_session(
                                                    HarnessKind::ExternalCli(kind),
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(7.0))
                                                    .child(div().size(px(6.5)).rounded_full().bg(
                                                        if installed {
                                                            theme.success
                                                        } else {
                                                            theme.text_muted
                                                        },
                                                    ))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_col()
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.5))
                                                                    .text_color(theme.text_primary)
                                                                    .child(kind.label()),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_size(px(9.5))
                                                                    .text_color(theme.text_muted)
                                                                    .child(det.display_path()),
                                                            ),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .px(px(7.0))
                                                    .py(px(2.0))
                                                    .rounded(theme.radius_pill())
                                                    .bg(if installed {
                                                        theme.accent_soft
                                                    } else {
                                                        theme.surface_bg
                                                    })
                                                    .text_size(px(9.5))
                                                    .text_color(if installed {
                                                        theme.accent_text
                                                    } else {
                                                        theme.text_muted
                                                    })
                                                    .child(if installed {
                                                        "Launch"
                                                    } else {
                                                        "Missing"
                                                    }),
                                            )
                                    },
                                )),
                        )
                        // Section 2: Custom CLI Agents + Inline Definition Form
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(theme.text_muted)
                                                .child("CUSTOM CLI AGENTS"),
                                        )
                                        .child(
                                            div()
                                                .id("toggle-custom-cli-form-btn")
                                                .px(px(7.0))
                                                .py(px(2.0))
                                                .rounded(theme.radius_pill())
                                                .cursor_pointer()
                                                .bg(theme.accent_soft)
                                                .text_size(px(10.0))
                                                .text_color(theme.accent_text)
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.sidebar.custom_form_open =
                                                        !this.sidebar.custom_form_open;
                                                    if this.sidebar.custom_form_open {
                                                        let h = this
                                                            .custom_name_input
                                                            .read(cx)
                                                            .focus_handle(cx);
                                                        window.focus(&h, cx);
                                                    }
                                                    cx.notify();
                                                }))
                                                .child(if custom_form_open {
                                                    "Cancel"
                                                } else {
                                                    "+ Add CLI Tool"
                                                }),
                                        ),
                                )
                                .children(custom_agents.into_iter().enumerate().map(|(idx, agent)| {
                                    let id = agent.id;
                                    let agent_launch = agent.clone();
                                    let resolved = agent.resolve_binary().is_some();
                                    div()
                                        .id(("custom-cli-row", idx))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .px(px(10.0))
                                        .py(px(6.0))
                                        .rounded(theme.radius_md())
                                        .cursor_pointer()
                                        .bg(theme.card_bg)
                                        .border_1()
                                        .border_color(theme.border_subtle)
                                        .hover(|s| {
                                            s.bg(theme.hover_bg)
                                                .border_color(theme.border_strong)
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.spawn_agent_session(
                                                HarnessKind::CustomCli(agent_launch.clone()),
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(7.0))
                                                .child(div().size(px(6.0)).rounded_full().bg(
                                                    if resolved {
                                                        theme.success
                                                    } else {
                                                        theme.text_muted
                                                    },
                                                ))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_col()
                                                        .child(
                                                            div()
                                                                .text_size(px(11.5))
                                                                .text_color(theme.text_primary)
                                                                .child(agent.name.clone()),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_size(px(9.5))
                                                                .text_color(theme.text_muted)
                                                                .child(format!(
                                                                    "{} {}",
                                                                    agent.binary,
                                                                    agent.args_template
                                                                )),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .id(("del-custom-cli", idx))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .size(px(18.0))
                                                .rounded_full()
                                                .hover(|s| s.bg(theme.danger_soft))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.sidebar.remove_custom_agent(id);
                                                    cx.notify();
                                                }))
                                                .child(icon_element(
                                                    ICON_CLOSE,
                                                    theme.text_muted,
                                                    10.0,
                                                )),
                                        )
                                }))
                                .when(custom_form_open, |el| {
                                    el.child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .p(px(9.0))
                                            .gap(px(6.0))
                                            .rounded(theme.radius_md())
                                            .bg(theme.card_bg)
                                            .border_1()
                                            .border_color(theme.border_strong)
                                            .child(
                                                div()
                                                    .px(px(8.0))
                                                    .py(px(5.0))
                                                    .rounded(theme.radius_sm())
                                                    .bg(theme.surface_bg)
                                                    .border_1()
                                                    .border_color(theme.border_subtle)
                                                    .child(self.custom_name_input.clone()),
                                            )
                                            .child(
                                                div()
                                                    .px(px(8.0))
                                                    .py(px(5.0))
                                                    .rounded(theme.radius_sm())
                                                    .bg(theme.surface_bg)
                                                    .border_1()
                                                    .border_color(theme.border_subtle)
                                                    .child(self.custom_bin_input.clone()),
                                            )
                                            .child(
                                                div()
                                                    .px(px(8.0))
                                                    .py(px(5.0))
                                                    .rounded(theme.radius_sm())
                                                    .bg(theme.surface_bg)
                                                    .border_1()
                                                    .border_color(theme.border_subtle)
                                                    .child(self.custom_args_input.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(9.5))
                                                    .text_color(theme.text_muted)
                                                    .child(
                                                        "Placeholders: {prompt} {url} {cdp_url} {context_file}",
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .id("save-custom-cli-btn")
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .py(px(6.0))
                                                    .rounded(theme.radius_pill())
                                                    .cursor_pointer()
                                                    .bg(theme.accent)
                                                    .text_size(px(11.0))
                                                    .text_color(theme.accent_ink)
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.save_custom_cli_agent(Some(window), cx);
                                                    }))
                                                    .child("Save & Launch Custom CLI"),
                                            ),
                                    )
                                }),
                        )
                        // Section 3: Built-in Harnesses
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(theme.text_muted)
                                        .child("BUILT-IN BROWSER AGENTS"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .gap(px(6.0))
                                        .children([
                                            (
                                                "launch-freehand-btn",
                                                "Freehand",
                                                "Bash + tab JSON",
                                                HarnessKind::Freehand,
                                            ),
                                            (
                                                "launch-browser-agent-btn",
                                                "Browser Agent",
                                                "Live CDP tools",
                                                HarnessKind::BrowserAgent,
                                            ),
                                        ]
                                        .into_iter()
                                        .map(|(id, title, sub, harness)| {
                                            div()
                                                .id(id)
                                                .flex()
                                                .flex_col()
                                                .flex_1()
                                                .px(px(10.0))
                                                .py(px(7.0))
                                                .rounded(theme.radius_md())
                                                .cursor_pointer()
                                                .bg(theme.card_bg)
                                                .border_1()
                                                .border_color(theme.border_subtle)
                                                .hover(|s| {
                                                    s.bg(theme.hover_bg)
                                                        .border_color(theme.border_strong)
                                                })
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    this.spawn_agent_session(
                                                        harness.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                }))
                                                .child(
                                                    div()
                                                        .text_size(px(11.5))
                                                        .text_color(theme.text_primary)
                                                        .child(title),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(9.5))
                                                        .text_color(theme.text_muted)
                                                        .child(sub),
                                                )
                                        })),
                                ),
                        ),
                )
            })
            // Built-in OAuth & AI Providers Sheet (full-height scrollable + Model Picker)
            .when(providers_open, |el| {
                let editing = self.sidebar.editing_token_provider;
                let status_msg = self.sidebar.oauth_status.clone();
                let pending_url = self.sidebar.oauth_pending_url.clone();
                let active_models: Vec<String> = {
                    let mut list: Vec<String> = active_provider
                        .available_models()
                        .iter()
                        .map(|s| (*s).to_owned())
                        .collect();
                    for m in &self.sidebar.discovered_models {
                        if !list.contains(m) {
                            list.push(m.clone());
                        }
                    }
                    if !active_model.is_empty() && !list.contains(&active_model) {
                        list.insert(0, active_model.clone());
                    }
                    list
                };
                let custom_endpoints = self.sidebar.custom_endpoints.endpoints().to_vec();
                let custom_ep_form_open = self.sidebar.custom_endpoint_form_open;
                let active_custom_ep_id = active_thread.config.custom_endpoint.as_ref().map(|e| e.id);
                let active_provider_title = active_thread
                    .config
                    .custom_endpoint
                    .as_ref()
                    .map(|e| e.name.clone())
                    .unwrap_or_else(|| active_provider.label().to_owned());
                el.child(
                    div()
                        .id("providers-oauth-drawer")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(14.0))
                        .py(px(14.0))
                        .gap(px(10.0))
                        .bg(theme.input_bg)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(theme.text_primary)
                                        .child("AI Providers & OAuth"),
                                )
                                .child(
                                    div()
                                        .id("close-providers-sheet-btn")
                                        .px(px(9.0))
                                        .py(px(3.0))
                                        .rounded(theme.radius_pill())
                                        .cursor_pointer()
                                        .bg(theme.card_bg)
                                        .border_1()
                                        .border_color(theme.border)
                                        .text_size(px(10.5))
                                        .text_color(theme.text_secondary)
                                        .hover(|s| s.bg(theme.hover_bg))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.sidebar.providers_open = false;
                                            cx.notify();
                                        }))
                                        .child("Back to Chat"),
                                ),
                        )
                        // Active Provider Model Selector + Live `/models` Discovery + Custom Model Input
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .p(px(10.0))
                                .gap(px(7.0))
                                .rounded(theme.radius_md())
                                .bg(theme.card_bg)
                                .border_1()
                                .border_color(theme.border_subtle)
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(theme.text_muted)
                                                .child(format!(
                                                    "MODEL ({})",
                                                    active_provider_title.to_uppercase()
                                                )),
                                        )
                                        .child(
                                            div()
                                                .id("fetch-live-models-btn")
                                                .px(px(7.0))
                                                .py(px(2.0))
                                                .rounded(theme.radius_pill())
                                                .cursor_pointer()
                                                .bg(theme.surface_bg)
                                                .border_1()
                                                .border_color(theme.border_subtle)
                                                .text_size(px(9.5))
                                                .text_color(theme.text_secondary)
                                                .hover(|s| {
                                                    s.bg(theme.hover_bg)
                                                        .text_color(theme.text_primary)
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.fetch_live_models(cx);
                                                }))
                                                .child("Fetch /models"),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_wrap()
                                        .gap(px(5.0))
                                        .children(active_models.into_iter().enumerate().map(
                                            |(m_idx, model_id)| {
                                                let selected = active_model == model_id;
                                                let display = model_id
                                                    .rsplit('/')
                                                    .next()
                                                    .unwrap_or(&model_id)
                                                    .to_owned();
                                                let click_id = model_id.clone();
                                                let mut pill = div()
                                                    .id(("prov-model-pill", m_idx))
                                                    .px(px(8.0))
                                                    .py(px(3.5))
                                                    .rounded(theme.radius_pill())
                                                    .cursor_pointer()
                                                    .text_size(px(10.0))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.sidebar.active_mut().config.model =
                                                            click_id.clone();
                                                        cx.notify();
                                                    }));
                                                pill = if selected {
                                                    pill.bg(theme.accent_soft)
                                                        .border_1()
                                                        .border_color(theme.accent)
                                                        .text_color(theme.accent_text)
                                                } else {
                                                    pill.bg(theme.surface_bg)
                                                        .border_1()
                                                        .border_color(theme.border_subtle)
                                                        .text_color(theme.text_secondary)
                                                        .hover(|s| {
                                                            s.bg(theme.hover_bg)
                                                                .text_color(theme.text_primary)
                                                        })
                                                };
                                                pill.child(display)
                                            },
                                        )),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(5.0))
                                        .child(
                                            div()
                                                .flex_1()
                                                .px(px(7.0))
                                                .py(px(4.0))
                                                .rounded(theme.radius_sm())
                                                .bg(theme.surface_bg)
                                                .border_1()
                                                .border_color(theme.border_subtle)
                                                .child(self.custom_model_input.clone()),
                                        )
                                        .child(
                                            div()
                                                .id("apply-custom-model-btn")
                                                .px(px(9.0))
                                                .py(px(4.0))
                                                .rounded(theme.radius_pill())
                                                .cursor_pointer()
                                                .bg(theme.accent_soft)
                                                .border_1()
                                                .border_color(theme.accent)
                                                .text_size(px(10.0))
                                                .text_color(theme.accent_text)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.apply_custom_model_id(cx);
                                                }))
                                                .child("Set"),
                                        ),
                                ),
                        )
                        // Custom OpenAI-Compatible Endpoints (LM Studio, Groq, Together, vLLM, Fireworks, LiteLLM, etc.)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(theme.text_muted)
                                                .child("OPENAI-COMPATIBLE ENDPOINTS"),
                                        )
                                        .child(
                                            div()
                                                .id("toggle-custom-endpoint-form-btn")
                                                .px(px(8.0))
                                                .py(px(2.5))
                                                .rounded(theme.radius_pill())
                                                .cursor_pointer()
                                                .bg(theme.accent_soft)
                                                .text_size(px(10.0))
                                                .text_color(theme.accent_text)
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.sidebar.custom_endpoint_form_open =
                                                        !this.sidebar.custom_endpoint_form_open;
                                                    if this.sidebar.custom_endpoint_form_open {
                                                        let h = this
                                                            .endpoint_name_input
                                                            .read(cx)
                                                            .focus_handle(cx);
                                                        window.focus(&h, cx);
                                                    }
                                                    cx.notify();
                                                }))
                                                .child(if custom_ep_form_open {
                                                    "Cancel"
                                                } else {
                                                    "+ Add Endpoint"
                                                }),
                                        ),
                                )
                                .children(custom_endpoints.into_iter().enumerate().map(
                                    |(ep_idx, ep)| {
                                        let ep_id = ep.id;
                                        let ep_select = ep.clone();
                                        let is_cur_ep = active_custom_ep_id == Some(ep_id);
                                        div()
                                            .id(("custom-ep-row", ep_idx))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.0))
                                            .px(px(10.0))
                                            .py(px(7.0))
                                            .rounded(theme.radius_md())
                                            .bg(if is_cur_ep {
                                                theme.glass_pill_bg()
                                            } else {
                                                theme.card_bg.into()
                                            })
                                            .border_1()
                                            .border_color(if is_cur_ep {
                                                theme.accent
                                            } else {
                                                theme.border_subtle
                                            })
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .items_center()
                                                    .gap(px(7.0))
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .size(px(6.0))
                                                            .rounded_full()
                                                            .bg(theme.success),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_col()
                                                            .min_w_0()
                                                            .overflow_hidden()
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.5))
                                                                    .text_color(theme.text_primary)
                                                                    .truncate()
                                                                    .child(ep.name.clone()),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_size(px(9.5))
                                                                    .text_color(theme.text_muted)
                                                                    .truncate()
                                                                    .child(ep.base_url.clone()),
                                                            ),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .flex_shrink_0()
                                                    .items_center()
                                                    .gap(px(4.0))
                                                    .child(
                                                        div()
                                                            .id(("use-custom-ep-btn", ep_idx))
                                                            .px(px(8.0))
                                                            .py(px(2.5))
                                                            .rounded(theme.radius_pill())
                                                            .cursor_pointer()
                                                            .bg(if is_cur_ep {
                                                                theme.accent.into()
                                                            } else {
                                                                theme.glass_pill_bg()
                                                            })
                                                            .text_size(px(9.5))
                                                            .text_color(if is_cur_ep {
                                                                theme.accent_ink
                                                            } else {
                                                                theme.text_primary
                                                            })
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.select_custom_endpoint(
                                                                        ep_select.clone(),
                                                                        Some(window),
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child(if is_cur_ep {
                                                                "Active"
                                                            } else {
                                                                "Chat"
                                                            }),
                                                    )
                                                    .child(
                                                        div()
                                                            .id(("del-custom-ep-btn", ep_idx))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .size(px(18.0))
                                                            .rounded_full()
                                                            .cursor_pointer()
                                                            .hover(|s| s.bg(theme.danger_soft))
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.sidebar
                                                                        .remove_custom_endpoint(
                                                                            ep_id,
                                                                        );
                                                                    cx.notify();
                                                                },
                                                            ))
                                                            .child(icon_element(
                                                                ICON_CLOSE,
                                                                theme.text_muted,
                                                                9.5,
                                                            )),
                                                    ),
                                            )
                                    },
                                ))
                                .when(custom_ep_form_open, |el| {
                                    let presets = [
                                        ("LM Studio", "http://127.0.0.1:1234/v1", "local-model", ""),
                                        ("Groq", "https://api.groq.com/openai/v1", "llama-3.3-70b-versatile", "$GROQ_API_KEY"),
                                        ("Together", "https://api.together.xyz/v1", "meta-llama/Llama-3.3-70B-Instruct-Turbo", "$TOGETHER_API_KEY"),
                                        ("Fireworks", "https://api.fireworks.ai/inference/v1", "accounts/fireworks/models/deepseek-v3", "$FIREWORKS_API_KEY"),
                                        ("vLLM", "http://127.0.0.1:8000/v1", "default", ""),
                                        ("LiteLLM", "http://127.0.0.1:4000/v1", "gpt-4.1", "$LITELLM_API_KEY"),
                                    ];
                                    el.child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .p(px(10.0))
                                            .gap(px(6.0))
                                            .rounded(theme.radius_md())
                                            .bg(theme.card_bg)
                                            .border_1()
                                            .border_color(theme.border_strong)
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .flex_wrap()
                                                    .gap(px(4.0))
                                                    .children(presets.into_iter().enumerate().map(
                                                        |(p_idx, (n, u, m, k))| {
                                                            div()
                                                                .id(("ep-preset", p_idx))
                                                                .px(px(7.0))
                                                                .py(px(2.5))
                                                                .rounded(theme.radius_pill())
                                                                .cursor_pointer()
                                                                .bg(theme.surface_bg)
                                                                .border_1()
                                                                .border_color(theme.border_subtle)
                                                                .text_size(px(9.5))
                                                                .text_color(theme.text_secondary)
                                                                .hover(|s| {
                                                                    s.bg(theme.hover_bg)
                                                                        .text_color(
                                                                            theme.text_primary,
                                                                        )
                                                                })
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        this.prefill_custom_endpoint(
                                                                            n, u, m, k, cx,
                                                                        );
                                                                    },
                                                                ))
                                                                .child(n)
                                                        },
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .px(px(8.0))
                                                    .py(px(5.0))
                                                    .rounded(theme.radius_sm())
                                                    .bg(theme.surface_bg)
                                                    .border_1()
                                                    .border_color(theme.border_subtle)
                                                    .child(self.endpoint_name_input.clone()),
                                            )
                                            .child(
                                                div()
                                                    .px(px(8.0))
                                                    .py(px(5.0))
                                                    .rounded(theme.radius_sm())
                                                    .bg(theme.surface_bg)
                                                    .border_1()
                                                    .border_color(theme.border_subtle)
                                                    .child(self.endpoint_url_input.clone()),
                                            )
                                            .child(
                                                div()
                                                    .px(px(8.0))
                                                    .py(px(5.0))
                                                    .rounded(theme.radius_sm())
                                                    .bg(theme.surface_bg)
                                                    .border_1()
                                                    .border_color(theme.border_subtle)
                                                    .child(self.endpoint_model_input.clone()),
                                            )
                                            .child(
                                                div()
                                                    .px(px(8.0))
                                                    .py(px(5.0))
                                                    .rounded(theme.radius_sm())
                                                    .bg(theme.surface_bg)
                                                    .border_1()
                                                    .border_color(theme.border_subtle)
                                                    .child(self.endpoint_key_input.clone()),
                                            )
                                            .child(
                                                div()
                                                    .id("save-custom-endpoint-btn")
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .py(px(6.0))
                                                    .rounded(theme.radius_pill())
                                                    .cursor_pointer()
                                                    .bg(theme.accent)
                                                    .text_size(px(11.0))
                                                    .text_color(theme.accent_ink)
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.save_custom_endpoint(Some(window), cx);
                                                    }))
                                                    .child("Save & Chat"),
                                            ),
                                    )
                                }),
                        )
                        .when_some(status_msg, |el, msg| {
                            el.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .px(px(9.0))
                                    .py(px(6.0))
                                    .rounded(theme.radius_sm())
                                    .bg(theme.accent_soft)
                                    .border_1()
                                    .border_color(theme.accent)
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(theme.accent_text)
                                            .child(msg),
                                    )
                                    .when_some(pending_url, |el, url| {
                                        el.child(
                                            div()
                                                .id("open-oauth-system-browser-btn")
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .justify_center()
                                                .gap(px(5.0))
                                                .py(px(4.0))
                                                .px(px(8.0))
                                                .rounded(theme.radius_pill())
                                                .cursor_pointer()
                                                .bg(theme.accent)
                                                .text_size(px(10.0))
                                                .text_color(theme.accent_ink)
                                                .on_click(cx.listener(move |_, _, _, _| {
                                                    let _ = std::process::Command::new("open")
                                                        .arg(&url)
                                                        .spawn();
                                                }))
                                                .child(
                                                    "Open in System Browser (for Google SSO)",
                                                ),
                                        )
                                    }),
                            )
                        })
                        .children(AgentSidebarState::all_providers().iter().enumerate().map(|(idx, &prov)| {
                            let connected = self.sidebar.is_provider_connected(prov);
                            let stored = self.sidebar.has_stored_token(prov);
                            let is_active = prov == active_provider
                                && !matches!(
                                    active_harness,
                                    HarnessKind::ExternalCli(_) | HarnessKind::CustomCli(_)
                                );
                            let is_cloud = ProviderKind::oauth_providers().contains(&prov);
                            let pkce_native = prov.supports_native_pkce_oauth();
                            let is_editing = editing == Some(prov);
                            let sub_label = self
                                .sidebar
                                .auth_store
                                .get(prov)
                                .and_then(|r| r.account_label.clone())
                                .unwrap_or_else(|| {
                                    if connected && !stored && !prov.env_key_names().is_empty() {
                                        format!("env: {}", prov.env_key_names()[0])
                                    } else {
                                        prov.default_model().to_owned()
                                    }
                                });

                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .id(("oauth-prov-row", idx))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.0))
                                        .px(px(10.0))
                                        .py(px(8.0))
                                        .rounded(theme.radius_md())
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let thread = this.sidebar.active_mut();
                                            if thread.config.provider != prov {
                                                thread.config.provider = prov;
                                                thread.config.model = prov.default_model().to_owned();
                                            }
                                            cx.notify();
                                        }))
                                        .bg(if is_active {
                                            theme.glass_pill_bg()
                                        } else {
                                            theme.card_bg.into()
                                        })
                                        .border_1()
                                        .border_color(if is_active {
                                            theme.accent
                                        } else {
                                            theme.border_subtle
                                        })
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .flex_1()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .items_center()
                                                .gap(px(7.0))
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .size(px(6.0))
                                                        .rounded_full()
                                                        .bg(if connected {
                                                            theme.success
                                                        } else {
                                                            theme.text_muted
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_col()
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .child(
                                                            div()
                                                                .text_size(px(11.5))
                                                                .text_color(theme.text_primary)
                                                                .child(prov.label()),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_size(px(9.5))
                                                                .text_color(theme.text_muted)
                                                                .truncate()
                                                                .child(sub_label),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .flex_shrink_0()
                                                .items_center()
                                                .gap(px(4.0))
                                                .when(is_cloud, |el| {
                                                    el.child(
                                                        div()
                                                            .id(("oauth-signin-btn", idx))
                                                            .px(px(7.0))
                                                            .py(px(2.5))
                                                            .rounded(theme.radius_pill())
                                                            .cursor_pointer()
                                                            .bg(if pkce_native {
                                                                theme.accent_soft
                                                            } else {
                                                                theme.surface_bg
                                                            })
                                                            .border_1()
                                                            .border_color(if pkce_native {
                                                                theme.accent
                                                            } else {
                                                                theme.border
                                                            })
                                                            .text_size(px(9.5))
                                                            .text_color(if pkce_native {
                                                                theme.accent_text
                                                            } else {
                                                                theme.text_secondary
                                                            })
                                                            .hover(|s| s.bg(theme.hover_bg))
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.start_provider_oauth(
                                                                        prov, window, cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child(if pkce_native {
                                                                "OAuth"
                                                            } else {
                                                                "Sign in"
                                                            }),
                                                    )
                                                    .child(
                                                        div()
                                                            .id(("paste-key-btn", idx))
                                                            .px(px(6.0))
                                                            .py(px(2.5))
                                                            .rounded(theme.radius_pill())
                                                            .cursor_pointer()
                                                            .bg(theme.surface_bg)
                                                            .border_1()
                                                            .border_color(theme.border_subtle)
                                                            .text_size(px(9.5))
                                                            .text_color(theme.text_muted)
                                                            .hover(|s| {
                                                                s.bg(theme.hover_bg)
                                                                    .text_color(theme.text_primary)
                                                            })
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.begin_paste_provider_token(
                                                                        prov, window, cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child("Key"),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .id(("use-prov-btn", idx))
                                                        .px(px(7.0))
                                                        .py(px(2.5))
                                                        .rounded(theme.radius_pill())
                                                        .cursor_pointer()
                                                        .bg(if is_active {
                                                            theme.accent.into()
                                                        } else {
                                                            theme.glass_pill_bg()
                                                        })
                                                        .text_size(px(9.5))
                                                        .text_color(if is_active {
                                                            theme.accent_ink
                                                        } else {
                                                            theme.text_primary
                                                        })
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                this.select_provider_for_chat(
                                                                    prov,
                                                                    Some(window),
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .child(if is_active {
                                                            "Active"
                                                        } else {
                                                            "Chat"
                                                        }),
                                                )
                                                .when(stored, |el| {
                                                    el.child(
                                                        div()
                                                            .id(("disconnect-prov-btn", idx))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .size(px(18.0))
                                                            .rounded_full()
                                                            .cursor_pointer()
                                                            .hover(|s| s.bg(theme.danger_soft))
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.sidebar
                                                                        .disconnect_provider(prov);
                                                                    cx.notify();
                                                                },
                                                            ))
                                                            .child(icon_element(
                                                                ICON_CLOSE,
                                                                theme.text_muted,
                                                                9.5,
                                                            )),
                                                    )
                                                }),
                                        ),
                                )
                                .when(is_editing, |el| {
                                    el.child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(5.0))
                                            .p(px(6.0))
                                            .rounded(theme.radius_sm())
                                            .bg(theme.surface_bg)
                                            .border_1()
                                            .border_color(theme.accent)
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .child(self.provider_token_input.clone()),
                                            )
                                            .child(
                                                div()
                                                    .id(("save-token-btn", idx))
                                                    .px(px(9.0))
                                                    .py(px(4.0))
                                                    .rounded(theme.radius_pill())
                                                    .cursor_pointer()
                                                    .bg(theme.accent)
                                                    .text_size(px(10.0))
                                                    .text_color(theme.accent_ink)
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.save_editing_provider_token(cx);
                                                    }))
                                                    .child("Save"),
                                            ),
                                    )
                                })
                        })),
                )
            })
            // Collapsible Settings Sheet (full-height scrollable with Model Picker)
            .when(settings_open, |el| {
                let all_harnesses = self.sidebar.all_harnesses();
                let active_models = active_provider.available_models();
                el.child(
                    div()
                        .id("agent-settings-drawer")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(14.0))
                        .py(px(14.0))
                        .gap(px(14.0))
                        .bg(theme.input_bg)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(theme.text_primary)
                                        .child("Agent Settings"),
                                )
                                .child(
                                    div()
                                        .id("close-settings-sheet-btn")
                                        .px(px(9.0))
                                        .py(px(3.0))
                                        .rounded(theme.radius_pill())
                                        .cursor_pointer()
                                        .bg(theme.card_bg)
                                        .border_1()
                                        .border_color(theme.border)
                                        .text_size(px(10.5))
                                        .text_color(theme.text_secondary)
                                        .hover(|s| s.bg(theme.hover_bg))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.sidebar.settings_open = false;
                                            cx.notify();
                                        }))
                                        .child("Back to Chat"),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(theme.text_muted)
                                        .child(format!("Model ({})", active_provider.label())),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_wrap()
                                        .gap(px(4.0))
                                        .children(active_models.iter().enumerate().map(
                                            |(m_idx, &model_id)| {
                                                let selected = active_model == model_id;
                                                let mut pill = div()
                                                    .id(("settings-model-pill", m_idx))
                                                    .px(px(8.0))
                                                    .py(px(3.5))
                                                    .rounded(theme.radius_pill())
                                                    .cursor_pointer()
                                                    .text_size(px(10.5))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.sidebar.active_mut().config.model =
                                                            model_id.to_owned();
                                                        cx.notify();
                                                    }));
                                                pill = if selected {
                                                    pill.bg(theme.accent_soft)
                                                        .border_1()
                                                        .border_color(theme.accent)
                                                        .text_color(theme.accent_text)
                                                } else {
                                                    pill.bg(theme.card_bg)
                                                        .text_color(theme.text_secondary)
                                                        .hover(|s| {
                                                            s.bg(theme.hover_bg)
                                                                .text_color(theme.text_primary)
                                                        })
                                                };
                                                pill.child(model_id)
                                            },
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(theme.text_muted)
                                        .child("Active Harness"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_wrap()
                                        .gap(px(4.0))
                                        .children(all_harnesses.into_iter().enumerate().map(
                                            |(idx, harness)| {
                                                let selected = harness == active_harness;
                                                let label = harness.label();
                                                let harness_click = harness.clone();
                                                let mut pill = div()
                                                    .id(("harness-pill", idx))
                                                    .px(px(9.0))
                                                    .py(px(4.0))
                                                    .rounded(theme.radius_pill())
                                                    .cursor_pointer()
                                                    .text_size(px(11.0))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.sidebar.active_mut().config.harness =
                                                            harness_click.clone();
                                                        cx.notify();
                                                    }));
                                                pill = if selected {
                                                    pill.bg(theme.accent_soft)
                                                        .border_1()
                                                        .border_color(theme.accent)
                                                        .text_color(theme.accent_text)
                                                } else {
                                                    pill.text_color(theme.text_secondary)
                                                        .hover(|s| {
                                                            s.bg(theme.hover_bg)
                                                                .text_color(theme.text_primary)
                                                        })
                                                };
                                                pill.child(label)
                                            },
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .id("toggle-tab-ctx")
                                        .px(px(9.0))
                                        .py(px(3.0))
                                        .rounded(theme.radius_pill())
                                        .cursor_pointer()
                                        .bg(if include_tab_ctx {
                                            theme.success_soft
                                        } else {
                                            theme.card_bg
                                        })
                                        .border_1()
                                        .border_color(if include_tab_ctx {
                                            theme.success
                                        } else {
                                            theme.border
                                        })
                                        .text_size(px(10.5))
                                        .text_color(if include_tab_ctx {
                                            theme.success
                                        } else {
                                            theme.text_muted
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let c = &mut this
                                                .sidebar
                                                .active_mut()
                                                .config
                                                .include_active_tab_context;
                                            *c = !*c;
                                            cx.notify();
                                        }))
                                        .child(if include_tab_ctx {
                                            "Tab Context: On"
                                        } else {
                                            "Tab Context: Off"
                                        }),
                                )
                                .when(active_harness == HarnessKind::Freehand, |el| {
                                    el.child(
                                        div()
                                            .id("toggle-freehand-sandbox")
                                            .px(px(9.0))
                                            .py(px(3.0))
                                            .rounded(theme.radius_pill())
                                            .cursor_pointer()
                                            .bg(theme.card_bg)
                                            .border_1()
                                            .border_color(theme.border)
                                            .text_size(px(10.5))
                                            .text_color(theme.text_secondary)
                                            .hover(|s| s.bg(theme.hover_bg))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.sidebar.toggle_freehand_sandbox();
                                                cx.notify();
                                            }))
                                            .child(self.sidebar.sandbox_label()),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.text_muted)
                                .child(compact_meter.clone()),
                        ),
                )
            })
            // Chat-Style Timeline (only rendered when no full-height sheet is open — zero crowding!)
            .when(!any_drawer_open, |el| {
                el.child(if active_thread.items.is_empty() {
                    div()
                        .id("agent-empty-state")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .justify_center()
                        .px(px(18.0))
                        .py(px(16.0))
                        .gap(px(16.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(38.0))
                                    .rounded(theme.radius_lg())
                                    .bg(theme.glass_pill_bg())
                                    .border_1()
                                    .border_color(theme.border_strong)
                                    .shadow(theme.glass_pill_shadow())
                                    .child(icon_element(ICON_AGENT, theme.accent, 18.0)),
                            )
                            .child(
                                div()
                                    .text_size(px(14.5))
                                    .text_color(theme.text_primary)
                                    .child("How can Solar help?"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child(active_harness.short_description()),
                            ),
                    )
                    // Quick-launch pills for detected CLIs + Connect AI Providers
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .justify_center()
                            .gap(px(5.0))
                            .children(installed_clis.into_iter().enumerate().map(|(idx, det)| {
                                let kind = det.kind;
                                let is_cur = active_harness == HarnessKind::ExternalCli(kind);
                                div()
                                    .id(("quick-cli-pill", idx))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(5.0))
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(theme.radius_pill())
                                    .cursor_pointer()
                                    .bg(if is_cur {
                                        theme.accent_soft
                                    } else {
                                        theme.card_bg
                                    })
                                    .border_1()
                                    .border_color(if is_cur {
                                        theme.accent
                                    } else {
                                        theme.border
                                    })
                                    .text_size(px(10.5))
                                    .text_color(if is_cur {
                                        theme.accent_text
                                    } else {
                                        theme.text_secondary
                                    })
                                    .hover(|s| s.bg(theme.hover_bg))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.spawn_agent_session(
                                            HarnessKind::ExternalCli(kind),
                                            window,
                                            cx,
                                        );
                                    }))
                                    .child(div().size(px(5.5)).rounded_full().bg(theme.success))
                                    .child(kind.label())
                            }))
                            .child(
                                div()
                                    .id("quick-connect-providers-pill")
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(5.0))
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(theme.radius_pill())
                                    .cursor_pointer()
                                    .bg(theme.card_bg)
                                    .border_1()
                                    .border_color(theme.border)
                                    .text_size(px(10.5))
                                    .text_color(theme.text_secondary)
                                    .hover(|s| {
                                        s.bg(theme.hover_bg).text_color(theme.text_primary)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_providers_drawer(cx);
                                    }))
                                    .child(icon_element(ICON_KEY, theme.accent, 11.0))
                                    .child("Connect AI"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .children(workflows.into_iter().enumerate().map(|(idx, wf)| {
                                let wf_clone = wf.clone();
                                div()
                                    .id(("side-wf", idx))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .px(px(12.0))
                                    .py(px(8.5))
                                    .rounded(theme.radius_md())
                                    .cursor_pointer()
                                    .bg(theme.card_bg)
                                    .border_1()
                                    .border_color(theme.border)
                                    .hover(|s| {
                                        s.bg(theme.hover_bg)
                                            .border_color(theme.border_strong)
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.launch_workflow(&wf_clone, cx);
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(1.0))
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .text_color(theme.text_primary)
                                                    .child(wf.title),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .text_color(theme.text_muted)
                                                    .child(wf.subtitle),
                                            ),
                                    )
                                    .child(icon_element(ICON_FORWARD, theme.text_muted, 12.0))
                            })),
                    )
                    .into_any_element()
                } else {
                    let speaker_label = match &active_harness {
                        HarnessKind::ExternalCli(cli) => cli.label().to_owned(),
                        HarnessKind::CustomCli(c) => c.name.clone(),
                        HarnessKind::Freehand | HarnessKind::BrowserAgent => {
                            format!("{} · {}", active_provider.label(), active_harness.label())
                        }
                    };
                    let waiting_for_reply = self.sidebar.running
                        && !matches!(
                            active_thread.items.last(),
                            Some(ThreadItem::Assistant { text, .. }) if !text.is_empty()
                        );
                    div()
                        .id("agent-timeline")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.chat_scroll)
                        .p(px(16.0))
                        .gap(px(12.0))
                        .children(active_thread.items.iter().map(|item| match item {
                            // Right-aligned User chat bubble
                            ThreadItem::User { text, timestamp } => div()
                                .flex()
                                .flex_col()
                                .ml(px(36.0))
                                .px(px(13.0))
                                .py(px(9.0))
                                .gap(px(3.0))
                                .rounded(theme.radius_lg())
                                .bg(theme.accent_soft)
                                .border_1()
                                .border_color(theme.accent)
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(theme.text_primary)
                                        .child(text.clone()),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .justify_end()
                                        .text_size(px(9.5))
                                        .text_color(theme.text_muted)
                                        .child(
                                            timestamp
                                                .with_timezone(&Local)
                                                .format("%H:%M")
                                                .to_string(),
                                        ),
                                )
                                .into_any_element(),
                            // Sleek compact 1-line tool pill (never dumps raw CLI commands)
                            ThreadItem::Tool { name, ok, .. } => {
                                let (badge, fg, bg) = match ok {
                                    Some(true) => ("Done", theme.success, theme.success_soft),
                                    Some(false) => ("Error", theme.danger, theme.danger_soft),
                                    None => ("Working…", theme.accent_text, theme.accent_soft),
                                };
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .mr(px(28.0))
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(theme.radius_pill())
                                    .bg(theme.input_bg)
                                    .border_1()
                                    .border_color(theme.border_subtle)
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(theme.text_muted)
                                            .child(format!("Used {name}")),
                                    )
                                    .child(
                                        div()
                                            .px(px(7.0))
                                            .py(px(1.5))
                                            .rounded(theme.radius_pill())
                                            .bg(bg)
                                            .text_size(px(9.0))
                                            .text_color(fg)
                                            .child(badge),
                                    )
                                    .into_any_element()
                            }
                            // Left-aligned Assistant chat bubble
                            ThreadItem::Assistant { text, timestamp } => div()
                                .flex()
                                .flex_col()
                                .mr(px(18.0))
                                .px(px(13.0))
                                .py(px(10.0))
                                .gap(px(5.0))
                                .rounded(theme.radius_lg())
                                .bg(theme.card_bg)
                                .border_1()
                                .border_color(theme.border)
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(5.0))
                                                .child(icon_element(ICON_AGENT, theme.accent, 11.0))
                                                .child(
                                                    div()
                                                        .text_size(px(10.0))
                                                        .text_color(theme.text_muted)
                                                        .child(speaker_label.clone()),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(9.5))
                                                .text_color(theme.text_muted)
                                                .child(
                                                    timestamp
                                                        .with_timezone(&Local)
                                                        .format("%H:%M")
                                                        .to_string(),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(theme.text_primary)
                                        .child(text.clone()),
                                )
                                .into_any_element(),
                            ThreadItem::Notice { text, is_error } => div()
                                .px(px(10.0))
                                .py(px(7.0))
                                .rounded(theme.radius_md())
                                .bg(if *is_error {
                                    theme.danger_soft
                                } else {
                                    theme.input_bg
                                })
                                .border_1()
                                .border_color(if *is_error {
                                    theme.danger
                                } else {
                                    theme.border_subtle
                                })
                                .text_size(px(11.0))
                                .text_color(if *is_error {
                                    theme.danger
                                } else {
                                    theme.text_secondary
                                })
                                .child(text.clone())
                                .into_any_element(),
                        }))
                        .when(waiting_for_reply, |el| {
                            let phase = (self.thinking_tick % 6) as usize;
                            let elapsed_secs = self
                                .run_started_at
                                .map(|s| s.elapsed().as_secs_f32())
                                .unwrap_or(0.0);
                            let dot_alphas = [
                                if phase == 0 || phase == 1 { 1.0 } else { 0.28 },
                                if phase == 2 || phase == 3 { 1.0 } else { 0.28 },
                                if phase == 4 || phase == 5 { 1.0 } else { 0.28 },
                            ];
                            let dot_sizes = [
                                if phase == 0 || phase == 1 { 6.5 } else { 5.0 },
                                if phase == 2 || phase == 3 { 6.5 } else { 5.0 },
                                if phase == 4 || phase == 5 { 6.5 } else { 5.0 },
                            ];
                            el.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .mr(px(32.0))
                                    .px(px(13.0))
                                    .py(px(10.0))
                                    .rounded(theme.radius_lg())
                                    .bg(theme.card_bg)
                                    .border_1()
                                    .border_color(theme.border)
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(4.0))
                                                    .children((0..3).map(|i| {
                                                        let mut c = theme.accent;
                                                        c.a = dot_alphas[i];
                                                        div()
                                                            .size(px(dot_sizes[i]))
                                                            .rounded_full()
                                                            .bg(c)
                                                    })),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(theme.text_secondary)
                                                    .child(format!("{} is thinking", speaker_label)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .text_color(theme.text_muted)
                                            .child(format!("{elapsed_secs:.1}s")),
                                    ),
                            )
                        })
                        .into_any_element()
                })
            })
            // Liquid Glass Capsule Composer
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .p(px(12.0))
                    .gap(px(6.0))
                    .when(self.sidebar.running || meter.steps > 0, |el| {
                        el.child(
                            div()
                                .px(px(6.0))
                                .text_size(px(10.5))
                                .text_color(theme.text_muted)
                                .child(if self.sidebar.running {
                                    format!("Thinking… · {compact_meter}")
                                } else {
                                    compact_meter
                                }),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .pl(px(14.0))
                            .pr(px(5.0))
                            .py(px(5.0))
                            .gap(px(8.0))
                            .rounded(theme.radius_pill())
                            .bg(theme.glass_pill_bg())
                            .border_1()
                            .border_color(theme.border_strong)
                            .shadow(theme.glass_pill_shadow())
                            .child(div().flex_1().child(self.agent_input.clone()))
                            .child(if self.sidebar.running {
                                div()
                                    .id("stop-agent-btn")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(28.0))
                                    .rounded(theme.radius_pill())
                                    .cursor_pointer()
                                    .bg(theme.danger)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.stop_agent_run(cx);
                                    }))
                                    .child(icon_element(ICON_STOP, theme.accent_ink, 12.0))
                            } else {
                                div()
                                    .id("run-agent-btn")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(28.0))
                                    .rounded(theme.radius_pill())
                                    .cursor_pointer()
                                    .bg(theme.accent)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let prompt = this.agent_input.read(cx).text();
                                        let trimmed = prompt.trim().to_owned();
                                        if !trimmed.is_empty() {
                                            this.agent_input.update(cx, |i, cx| i.clear(cx));
                                            this.start_agent_run(trimmed, cx);
                                        }
                                    }))
                                    .child(icon_element(ICON_ARROW_UP, theme.accent_ink, 14.0))
                            }),
                    ),
            )
    }
}

/// Authored 16×16 stroke icons, one weight (1.4) across the entire chrome.
const ICON_PLUS: &[&str] = &["M8 3.6v8.8M3.6 8h8.8"];
const ICON_CLOSE: &[&str] = &["M4.5 4.5l7 7M11.5 4.5l-7 7"];
const ICON_BACK: &[&str] = &["M9.75 3.75L5.5 8l4.25 4.25"];
const ICON_FORWARD: &[&str] = &["M6.25 3.75L10.5 8l-4.25 4.25"];
const ICON_RELOAD: &[&str] = &["M13 8a5 5 0 1 1-1.6-3.68", "M12.6 2.6v3h-3"];
const ICON_HOME: &[&str] = &["M3 7.6L8 3.4l5 4.2", "M4.6 6.6V12h6.8V6.6"];
const ICON_MOON: &[&str] = &["M13.2 9.6A5.6 5.6 0 1 1 6.4 2.8a4.6 4.6 0 0 0 6.8 6.8z"];
const ICON_SUN: &[&str] = &[
    "M8 5.4A2.6 2.6 0 1 0 8 10.6A2.6 2.6 0 1 0 8 5.4",
    "M8 1.6v1.4M8 13v1.4M1.6 8h1.4M13 8h1.4M3.5 3.5l1 1M11.5 11.5l1 1M12.5 3.5l-1 1M4.5 11.5l-1 1",
];
const ICON_HIBERNATE: &[&str] = &["M2.5 5.5h11M4.5 8.5h7M6.5 11.5h3"];
const ICON_AGENT: &[&str] = &["M8 2.4l1.25 3.35L12.6 7l-3.35 1.25L8 11.6L6.75 8.25L3.4 7l3.35-1.25z"];
const ICON_STAR: &[&str] = &["M8 2.5l1.65 3.35 3.7.54-2.68 2.61.63 3.68L8 10.95 4.7 12.68l.63-3.68L2.65 6.39l3.7-.54z"];
const ICON_BOOKMARKS: &[&str] = &["M4.2 2.8h7.6v10.4L8 10.6l-3.8 2.6z"];
const ICON_DOWNLOAD: &[&str] = &["M8 2.8v7.4M5 7.4L8 10.4l3-3", "M3.2 12.8h9.6"];
const ICON_SEARCH: &[&str] = &["M7.2 3.2a4 4 0 1 0 0 8 4 4 0 1 0 0-8", "M10.2 10.2l2.8 2.8"];
const ICON_LOCK: &[&str] = &[
    "M4.5 7.2h7v5.2h-7z",
    "M5.8 7.2V5.4a2.2 2.2 0 1 1 4.4 0v1.8",
];
const ICON_SLIDERS: &[&str] = &[
    "M3 5h10M3 11h10",
    "M6.2 3.4v3.2M9.8 9.4v3.2",
];
const ICON_CHEVRON_UP: &[&str] = &["M4.25 9.75L8 6l3.75 3.75"];
const ICON_CHEVRON_DOWN: &[&str] = &["M4.25 6.25L8 10l3.75-3.75"];
const ICON_DETACH: &[&str] = &["M9.2 3.2h3.6v3.6M12.6 3.4L7.4 8.6", "M11.6 9.4v2.8H3.8V4.4h2.8"];
const ICON_ARROW_UP: &[&str] = &["M8 12.2V3.8M4.5 7.2L8 3.8l3.5 3.4"];
const ICON_STOP: &[&str] = &["M4.6 4.6h6.8v6.8H4.6z"];
const ICON_KEY: &[&str] = &[
    "M6.2 6.8a2.8 2.8 0 1 0 0 5.6 2.8 2.8 0 1 0 0-5.6",
    "M8.4 7.6L13 3m-2.2 2.2L12.4 6.8M11.6 3.8l1.6 1.6",
];

fn icon_svg(paths: &[&str], size: f32) -> String {
    let strokes: String = paths
        .iter()
        .map(|d| {
            format!(
                r##"<path d="{d}" stroke="#FFFFFF" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"##
            )
        })
        .collect();
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" width="{size}" height="{size}">{strokes}</svg>"#
    )
}

fn icon_element(paths: &[&str], tint: Hsla, size: f32) -> impl IntoElement {
    svg()
        .size(px(size))
        .text_color(tint)
        .data(icon_svg(paths, size).as_bytes())
}

/// Quiet chrome button: circular glass hover affordance, icon instead of glyph.
fn icon_btn(
    id: &'static str,
    paths: &'static [&'static str],
    theme: SolarTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    icon_btn_tinted(id, paths, theme.control_tint(), theme, on_click)
}

fn icon_btn_tinted(
    id: &'static str,
    paths: &'static [&'static str],
    tint: Hsla,
    theme: SolarTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .size(px(26.0))
        .rounded(theme.radius_pill())
        .cursor_pointer()
        .hover(move |s| s.bg(theme.hover_bg))
        .on_click(on_click)
        .child(icon_element(paths, tint, 14.5))
}

fn nav_btn(
    id: &'static str,
    paths: &'static [&'static str],
    theme: SolarTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    icon_btn(id, paths, theme, on_click)
}

fn agent_toggle_btn(
    theme: SolarTheme,
    open: bool,
    running: bool,
    cx: &mut Context<SolarBrowser>,
) -> impl IntoElement {
    let mut btn = div()
        .id("sidebar-toggle-btn")
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .h(px(28.0))
        .px(px(11.0))
        .rounded(theme.radius_pill())
        .cursor_pointer()
        .text_size(px(11.5))
        .on_click(cx.listener(|this, _, _, cx| {
            this.sidebar.open = !this.sidebar.open;
            cx.notify();
        }));

    btn = if open {
        btn.bg(theme.accent_soft)
            .border_1()
            .border_color(theme.accent)
            .text_color(theme.accent_text)
            .shadow(theme.glass_pill_shadow())
            .hover(|s| s.bg(theme.accent).text_color(theme.accent_ink))
    } else {
        btn.bg(theme.glass_pill_bg())
            .border_1()
            .border_color(theme.border)
            .text_color(theme.text_secondary)
            .hover(|s| s.bg(theme.hover_bg).text_color(theme.text_primary))
    };

    btn.child(icon_element(
        ICON_AGENT,
        if open {
            theme.accent
        } else {
            theme.control_tint()
        },
        13.0,
    ))
    .child(if running { "Running" } else { "Agents" })
}

impl Focusable for SolarBrowser {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SolarBrowser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme();
        let show_sidebar = self.sidebar.open;
        let show_bookmarks = self.bookmarks.bar_visible;

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.chrome_glass)
            .text_color(theme.text_primary)
            .key_context("SolarBrowser")
            .track_focus(&self.focus_handle(cx))
            .on_action(cx.listener(Self::action_focus_omnibox))
            .on_action(cx.listener(Self::action_new_tab))
            .on_action(cx.listener(Self::action_close_tab))
            .on_action(cx.listener(Self::action_next_tab))
            .on_action(cx.listener(Self::action_prev_tab))
            .on_action(cx.listener(Self::action_detach_tab))
            .on_action(cx.listener(Self::action_switch_tab_1))
            .on_action(cx.listener(Self::action_switch_tab_2))
            .on_action(cx.listener(Self::action_switch_tab_3))
            .on_action(cx.listener(Self::action_switch_tab_4))
            .on_action(cx.listener(Self::action_switch_tab_5))
            .on_action(cx.listener(Self::action_switch_tab_6))
            .on_action(cx.listener(Self::action_switch_tab_7))
            .on_action(cx.listener(Self::action_switch_tab_8))
            .on_action(cx.listener(Self::action_switch_tab_9))
            .on_action(cx.listener(Self::action_reload))
            .on_action(cx.listener(Self::action_back))
            .on_action(cx.listener(Self::action_forward))
            .on_action(cx.listener(Self::action_find_in_page))
            .on_action(cx.listener(Self::action_find_next))
            .on_action(cx.listener(Self::action_find_previous))
            .on_action(cx.listener(Self::action_bookmark_active))
            .on_action(cx.listener(Self::action_toggle_bookmarks_bar))
            .on_action(cx.listener(Self::action_toggle_downloads))
            .on_action(cx.listener(Self::action_toggle_sidebar))
            .on_action(cx.listener(Self::action_toggle_theme))
            .on_action(cx.listener(Self::action_quit))
            .child(self.render_tab_bar(theme, cx))
            .child(self.render_toolbar(theme, window, cx))
            .when(show_bookmarks, |el| {
                el.child(self.render_bookmarks_bar(theme, cx))
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px(px(8.0))
                    .pb(px(8.0))
                    .gap(px(8.0))
                    .overflow_hidden()
                    .child(self.render_viewport(theme, cx))
                    .when(show_sidebar, |el| {
                        el.child(self.render_agent_sidebar(theme, cx))
                    }),
            )
    }
}
