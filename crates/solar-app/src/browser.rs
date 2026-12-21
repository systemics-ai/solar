use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use gpui::{
    App, Bounds, Context, Entity, FocusHandle, Focusable, Hsla, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, RenderImage, ScrollEvent, Task, TitlebarOptions,
    Window, WindowBackgroundAppearance, WindowBounds, WindowOptions, actions, div, img, point,
    prelude::*, px, size, svg,
};
use solar_agent::{AgentEvent, HarnessKind, WorkflowPreset, builtin_workflows, run_agent};
use solar_engine::{
    BrowserEngine, ChromiumConfig, EngineStatus, MouseButtonKind, MouseEventType, TabId, TabInfo,
};
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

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

                if next_frame.is_none()
                    && drained_events.is_empty()
                    && drained_downloads.is_empty()
                    && periodic.is_none()
                {
                    continue;
                }

                let updated = this.update(cx, |this, cx| {
                    if let Some(frame_opt) = next_frame {
                        if let Some(prev) = std::mem::replace(&mut this.current_frame, frame_opt) {
                            cx.drop_image(prev, None);
                        }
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
                    }
                    for ev in drained_events {
                        this.apply_agent_event(ev);
                    }
                    for dl in drained_downloads {
                        this.downloads.apply_event(dl);
                    }
                    cx.notify();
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
                self.sidebar.items.push(ThreadItem::Notice {
                    text: message,
                    is_error: false,
                });
            }
            AgentEvent::ToolInvoked {
                step,
                name,
                input_preview,
            } => {
                self.sidebar.items.push(ThreadItem::Tool {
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
                if let Some(ThreadItem::Tool {
                    output_preview: out,
                    ok: status,
                    ..
                }) = self.sidebar.items.iter_mut().rev().find(|item| {
                    matches!(item, ThreadItem::Tool { step: s, name: n, output_preview: None, .. } if *s == step && *n == name)
                }) {
                    *out = Some(output_preview);
                    *status = Some(ok);
                } else {
                    self.sidebar.items.push(ThreadItem::Tool {
                        step,
                        name,
                        input_preview: String::new(),
                        output_preview: Some(output_preview),
                        ok: Some(ok),
                    });
                }
            }
            AgentEvent::MeterUpdated(meter) => {
                self.sidebar.meter = meter;
            }
            AgentEvent::TranscriptPath(path) => {
                self.sidebar.transcript_path = Some(path);
            }
            AgentEvent::AssistantMessage { text, timestamp } => {
                self.sidebar
                    .items
                    .push(ThreadItem::Assistant { text, timestamp });
            }
            AgentEvent::Finished { meter } => {
                self.sidebar.meter = meter;
                self.sidebar.running = false;
                self.agent_cancel_tx = None;
            }
            AgentEvent::Error(err) => {
                self.sidebar.items.push(ThreadItem::Notice {
                    text: err,
                    is_error: true,
                });
                self.sidebar.running = false;
                self.agent_cancel_tx = None;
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
        self.omnibox.update(cx, |i, cx| {
            i.set_colors(
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                cx,
            );
        });
        self.agent_input.update(cx, |i, cx| {
            i.set_colors(
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                cx,
            );
        });
        self.find_input.update(cx, |i, cx| {
            i.set_colors(
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                cx,
            );
        });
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
        self.sidebar.running = true;
        self.sidebar.items.push(ThreadItem::User {
            text: prompt.clone(),
            timestamp: Utc::now(),
        });

        let (cancel_tx, cancel_rx) = watch::channel(false);
        self.agent_cancel_tx = Some(cancel_tx);

        let config = self.sidebar.config.clone();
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
        cx.notify();
    }

    fn launch_workflow(&mut self, workflow: &WorkflowPreset, cx: &mut Context<Self>) {
        self.sidebar.config.harness = workflow.recommended_harness;
        self.start_agent_run(workflow.prompt.to_owned(), cx);
    }

    fn new_agent_thread(&mut self, cx: &mut Context<Self>) {
        self.stop_agent_run(cx);
        self.sidebar.config.session_id = Uuid::new_v4();
        self.sidebar.meter = Default::default();
        self.sidebar.transcript_path = None;
        self.sidebar.items.clear();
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
        _cx: &mut Context<Self>,
    ) {
        let key = ev.keystroke.key.clone();
        let key_char = ev.keystroke.key_char.clone();
        let mut mods = 0;
        if ev.keystroke.modifiers.alt {
            mods |= 1;
        }
        if ev.keystroke.modifiers.control {
            mods |= 2;
        }
        if ev.keystroke.modifiers.platform {
            mods |= 4;
        }
        if ev.keystroke.modifiers.shift {
            mods |= 8;
        }
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let mapped = match key.as_str() {
                "enter" => "Enter",
                "backspace" => "Backspace",
                "tab" => "Tab",
                "escape" => "Escape",
                "up" => "ArrowUp",
                "down" => "ArrowDown",
                "left" => "ArrowLeft",
                "right" => "ArrowRight",
                other => other,
            };
            let _ = engine
                .dispatch_key(mapped, key_char.as_deref(), mods)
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

    /// Floating Liquid Glass Agent Inspector: conversation-first layout with collapsible settings.
    fn render_agent_sidebar(&self, theme: SolarTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let active_harness = self.sidebar.config.harness;
        let active_provider = self.sidebar.config.provider;
        let settings_open = self.sidebar.settings_open;
        let workflows = builtin_workflows();
        let meter = &self.sidebar.meter;
        let compact_meter = format!(
            "{} steps · {} tok · ${:.3}",
            meter.steps,
            meter.input_tokens + meter.output_tokens,
            meter.estimated_cost_usd
        );

        div()
            .flex()
            .flex_col()
            .w(px(360.0))
            .h_full()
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
                    .items_center()
                    .justify_between()
                    .h(px(46.0))
                    .px(px(14.0))
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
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
                                            .text_size(px(10.5))
                                            .text_color(theme.text_muted)
                                            .child(format!(
                                                "{} · {}",
                                                active_harness.label(),
                                                active_provider.label()
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.0))
                            .child(icon_btn(
                                "new-thread-btn",
                                ICON_PLUS,
                                theme,
                                cx.listener(|this, _, _, cx| this.new_agent_thread(cx)),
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
            // Collapsible Settings Drawer (keeps conversation serene by default)
            .when(settings_open, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .px(px(14.0))
                        .py(px(12.0))
                        .gap(px(10.0))
                        .bg(theme.input_bg)
                        .border_b_1()
                        .border_color(theme.border_subtle)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(theme.text_muted)
                                        .child("Harness"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_wrap()
                                        .gap(px(4.0))
                                        .children(AgentSidebarState::all_harnesses().iter().enumerate().map(
                                            |(idx, &harness)| {
                                                let selected = harness == active_harness;
                                                let mut pill = div()
                                                    .id(("harness-pill", idx))
                                                    .px(px(9.0))
                                                    .py(px(4.0))
                                                    .rounded(theme.radius_pill())
                                                    .cursor_pointer()
                                                    .text_size(px(11.0))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.sidebar.config.harness = harness;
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
                                                pill.child(harness.label())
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
                                        .child("Model Provider"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_wrap()
                                        .gap(px(4.0))
                                        .children(AgentSidebarState::all_providers().iter().enumerate().map(
                                            |(idx, &provider)| {
                                                let selected = provider == active_provider;
                                                let ready = provider.has_credentials();
                                                let mut pill = div()
                                                    .id(("provider-pill", idx))
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(5.0))
                                                    .px(px(8.0))
                                                    .py(px(3.0))
                                                    .rounded(theme.radius_pill())
                                                    .cursor_pointer()
                                                    .text_size(px(10.5))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.sidebar.config.provider = provider;
                                                        this.sidebar.config.model =
                                                            provider.default_model().to_owned();
                                                        cx.notify();
                                                    }));
                                                pill = if selected {
                                                    pill.bg(theme.glass_pill_bg())
                                                        .border_1()
                                                        .border_color(theme.border_strong)
                                                        .text_color(theme.text_primary)
                                                } else {
                                                    pill.text_color(theme.text_secondary)
                                                        .hover(|s| {
                                                            s.bg(theme.hover_bg)
                                                                .text_color(theme.text_primary)
                                                        })
                                                };
                                                pill.child(div().size(px(5.0)).rounded_full().bg(
                                                    if ready {
                                                        theme.success
                                                    } else {
                                                        theme.text_muted
                                                    },
                                                ))
                                                .child(provider.label())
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
                                        .bg(if self.sidebar.config.include_active_tab_context {
                                            theme.success_soft
                                        } else {
                                            theme.card_bg
                                        })
                                        .border_1()
                                        .border_color(
                                            if self.sidebar.config.include_active_tab_context {
                                                theme.success
                                            } else {
                                                theme.border
                                            },
                                        )
                                        .text_size(px(10.5))
                                        .text_color(
                                            if self.sidebar.config.include_active_tab_context {
                                                theme.success
                                            } else {
                                                theme.text_muted
                                            },
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.sidebar.config.include_active_tab_context =
                                                !this.sidebar.config.include_active_tab_context;
                                            cx.notify();
                                        }))
                                        .child(if self.sidebar.config.include_active_tab_context {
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
            // Conversation & Tool Trace Timeline (or serene Welcome empty state)
            .child(if self.sidebar.items.is_empty() {
                div()
                    .id("agent-empty-state")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .justify_center()
                    .px(px(18.0))
                    .gap(px(16.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(8.0))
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
                                    .text_size(px(11.5))
                                    .text_color(theme.text_muted)
                                    .child(active_harness.short_description()),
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
                                    .py(px(9.0))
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
                div()
                    .id("agent-timeline")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .overflow_y_scroll()
                    .p(px(14.0))
                    .gap(px(10.0))
                    .children(self.sidebar.items.iter().map(|item| match item {
                        ThreadItem::User { text, timestamp } => div()
                            .flex()
                            .flex_col()
                            .p(px(11.0))
                            .gap(px(4.0))
                            .rounded(theme.radius_lg())
                            .bg(theme.accent_soft)
                            .border_1()
                            .border_color(theme.accent)
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .text_color(theme.accent_text)
                                            .child("You"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .text_color(theme.text_muted)
                                            .child(timestamp.format("%H:%M").to_string()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme.text_primary)
                                    .child(text.clone()),
                            )
                            .into_any_element(),
                        ThreadItem::Tool {
                            step,
                            name,
                            input_preview,
                            output_preview,
                            ok,
                        } => {
                            let badge = match ok {
                                Some(true) => ("Done", theme.success, theme.success_soft),
                                Some(false) => ("Error", theme.danger, theme.danger_soft),
                                None => ("Running", theme.accent_text, theme.accent_soft),
                            };
                            div()
                                .flex()
                                .flex_col()
                                .p(px(10.0))
                                .gap(px(5.0))
                                .rounded(theme.radius_md())
                                .bg(theme.input_bg)
                                .border_1()
                                .border_color(theme.border_subtle)
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .justify_between()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(theme.text_primary)
                                                .child(format!("Step {step} · {name}")),
                                        )
                                        .child(
                                            div()
                                                .px(px(7.0))
                                                .py(px(1.0))
                                                .rounded(theme.radius_pill())
                                                .bg(badge.2)
                                                .text_size(px(9.5))
                                                .text_color(badge.1)
                                                .child(badge.0),
                                        ),
                                )
                                .when(!input_preview.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_secondary)
                                            .child(format!("$ {input_preview}")),
                                    )
                                })
                                .when_some(output_preview.clone(), |el, out| {
                                    el.child(
                                        div()
                                            .p(px(7.0))
                                            .rounded(theme.radius_sm())
                                            .bg(theme.surface_bg)
                                            .text_size(px(10.5))
                                            .text_color(theme.text_muted)
                                            .child(out),
                                    )
                                })
                                .into_any_element()
                        }
                        ThreadItem::Assistant { text, timestamp } => div()
                            .flex()
                            .flex_col()
                            .p(px(11.0))
                            .gap(px(4.0))
                            .rounded(theme.radius_lg())
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border)
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .text_color(theme.text_muted)
                                            .child(format!("Solar · {}", active_harness.label())),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .text_color(theme.text_muted)
                                            .child(timestamp.format("%H:%M").to_string()),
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
                            .p(px(9.0))
                            .rounded(theme.radius_md())
                            .bg(if *is_error {
                                theme.danger_soft
                            } else {
                                theme.card_bg
                            })
                            .border_1()
                            .border_color(if *is_error {
                                theme.danger
                            } else {
                                theme.border_subtle
                            })
                            .text_size(px(11.5))
                            .text_color(if *is_error {
                                theme.danger
                            } else {
                                theme.text_secondary
                            })
                            .child(text.clone())
                            .into_any_element(),
                    }))
                    .into_any_element()
            })
            // Liquid Glass Capsule Composer
            .child(
                div()
                    .flex()
                    .flex_col()
                    .p(px(12.0))
                    .gap(px(6.0))
                    .when(self.sidebar.running || meter.steps > 0, |el| {
                        el.child(
                            div()
                                .px(px(6.0))
                                .text_size(px(10.5))
                                .text_color(theme.text_muted)
                                .child(compact_meter),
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
