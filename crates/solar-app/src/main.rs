#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod browser;
mod cef_runtime;
mod controllers;
mod input;
mod markdown;
mod sidebar;
mod theme;
mod viewport;

use std::sync::Arc;

use gpui::{
    App, Bounds, Focusable, Menu, MenuItem, OsAction, TitlebarOptions,
    WindowBackgroundAppearance, WindowBounds, WindowOptions, point, prelude::*, px, size,
};
use gpui_platform::application;
use solar_engine::BrowserEngine;
use tracing::{info, warn};

use crate::browser::{
    ClearBrowsingData, CloseTab, DetachActiveTab, FindInPage, FindNext, FindPrevious, FocusOmnibox,
    HardReloadTab, NavigateBack, NavigateForward, NewTab, NextTab, PrevTab, PrintPage, QuitApp,
    ReloadTab, ReopenClosedTab, SolarBrowser, ToggleBookmarksBar, ToggleDevTools, ToggleDownloads,
    TogglePasswords, ToggleProfiles, ToggleSidebar, ToggleTheme, TouchIdAutofill, ZoomIn, ZoomOut,
    ZoomReset,
};
use crate::controllers::{ProfileRegistry, ProfileSettings, ProfileThemePref, ShortcutRegistry};
use crate::input::{Copy, Cut, Paste, SelectAll, register_input_keybindings};
use crate::theme::ThemeMode;

fn main() {
    #[cfg(target_os = "linux")]
    cef_runtime::execute_subprocess_if_needed();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                "solar_cdp=info,solar_engine=info,solar_agent=info,solar_app=info".into()
            }),
        )
        .init();

    // Load Chromium Embedded Framework 158 and keep it alive for the entire process lifetime.
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    let _cef_guard = {
        let guard = cef_runtime::load_cef_framework();
        #[cfg(target_os = "macos")]
        if guard.is_some() {
            cef_runtime::install_cr_app_protocol();
        }
        if guard.is_none() {
            warn!("CEF 158 runtime unavailable; Solar will fall back to external CDP mode");
        }
        guard
    };

    let (initial_url, forced_theme, initial_panel, initial_profile) = parse_cli_args();
    let registry = ProfileRegistry::load_default();
    let active_profile_id = initial_profile
        .as_deref()
        .and_then(|sel| registry.resolve_selector(sel))
        .unwrap_or_else(|| registry.active_id().to_owned());
    solar_agent::set_active_profile_id(&active_profile_id);
    let profile_settings = ProfileSettings::load_for_profile(&active_profile_id);
    let effective_forced_theme = forced_theme.or(match profile_settings.theme_pref {
        ProfileThemePref::System => None,
        ProfileThemePref::Dark => Some(ThemeMode::Dark),
        ProfileThemePref::Light => Some(ThemeMode::Light),
    });

    let runtime = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("Failed to initialize Tokio runtime"),
    );

    let engine = BrowserEngine::new_uninitialized();
    let quit_runtime = Arc::clone(&runtime);
    let quit_engine = engine.clone();
    let init_runtime = Arc::clone(&runtime);
    let init_engine = engine.clone();

    application().run(move |cx: &mut App| {
        // Initialize in-process Chromium 158 (headed CALayer on macOS, OSR on Windows & Linux).
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        {
            let debug_port = cef_runtime::allocate_debug_port();
            let profile_dir = cef_runtime::cef_profile_dir();
            match cef_runtime::init_cef(debug_port, &profile_dir) {
                Ok(()) => {
                    info!(debug_port, "Solar running on native embedded Chromium 158 (CEF)");
                    init_runtime.block_on(init_engine.attach_native_cef_host(
                        debug_port,
                        "Chromium/158 (CEF Native)".into(),
                        profile_dir,
                    ));
                }
                Err(err) => {
                    warn!("Failed to initialize CEF 158 ({err}); falling back to CDP mode");
                }
            }
        }

        cx.on_app_quit(move |_| {
            let rt = Arc::clone(&quit_runtime);
            let eng = quit_engine.clone();
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            let is_native = cef_runtime::is_cef_initialized();
            #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
            let is_native = false;
            async move {
                ProfileRegistry::cleanup_guest_dir();
                if is_native {
                    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
                    cef_runtime::shutdown_cef();
                    rt.block_on(eng.shutdown_native());
                } else {
                    rt.block_on(eng.shutdown());
                }
            }
        })
        .detach();

        register_input_keybindings(cx);
        ShortcutRegistry::bind_all(cx);
        cx.set_menus(vec![
            Menu::new("Solar").items(vec![MenuItem::action("Quit Solar", QuitApp)]),
            Menu::new("File").items(vec![
                MenuItem::action("New Tab", NewTab),
                MenuItem::action("Close Tab", CloseTab),
                MenuItem::action("Detach Tab", DetachActiveTab),
                MenuItem::separator(),
                MenuItem::action("Open Location…", FocusOmnibox),
                MenuItem::action("Print…", PrintPage),
            ]),
            Menu::new("Edit").items(vec![
                MenuItem::os_action("Cut", Cut, OsAction::Cut),
                MenuItem::os_action("Copy", Copy, OsAction::Copy),
                MenuItem::os_action("Paste", Paste, OsAction::Paste),
                MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
                MenuItem::separator(),
                MenuItem::action("Find…", FindInPage),
                MenuItem::action("Find Next", FindNext),
                MenuItem::action("Find Previous", FindPrevious),
            ]),
            Menu::new("View").items(vec![
                MenuItem::action("Reload Page", ReloadTab),
                MenuItem::action("Hard Reload Page", HardReloadTab),
                MenuItem::separator(),
                MenuItem::action("Zoom In", ZoomIn),
                MenuItem::action("Zoom Out", ZoomOut),
                MenuItem::action("Actual Size", ZoomReset),
                MenuItem::separator(),
                MenuItem::action("Toggle Bookmarks Bar", ToggleBookmarksBar),
                MenuItem::action("Toggle Agent Sidebar", ToggleSidebar),
                MenuItem::action("Toggle Theme", ToggleTheme),
                MenuItem::separator(),
                MenuItem::action("Developer Tools", ToggleDevTools),
            ]),
            Menu::new("History").items(vec![
                MenuItem::action("Back", NavigateBack),
                MenuItem::action("Forward", NavigateForward),
                MenuItem::separator(),
                MenuItem::action("Reopen Closed Tab", ReopenClosedTab),
                MenuItem::action("Clear Browsing Data…", ClearBrowsingData),
            ]),
            Menu::new("Window").items(vec![
                MenuItem::action("Downloads", ToggleDownloads),
                MenuItem::action(
                    if cfg!(target_os = "macos") {
                        "Passwords & Touch ID"
                    } else {
                        "Passwords & Autofill"
                    },
                    TogglePasswords,
                ),
                MenuItem::action(
                    if cfg!(target_os = "macos") {
                        "Autofill with Touch ID"
                    } else {
                        "Unlock & Autofill"
                    },
                    TouchIdAutofill,
                ),
                MenuItem::separator(),
                MenuItem::action("User Profiles…", ToggleProfiles),
                MenuItem::separator(),
                MenuItem::action("Next Tab", NextTab),
                MenuItem::action("Previous Tab", PrevTab),
            ]),
        ]);

        let bounds = Bounds::centered(None, size(px(1440.0), px(920.0)), cx);
        let rt = Arc::clone(&runtime);
        let eng = engine.clone();
        let start_url = initial_url.clone();
        let start_panel = initial_panel.clone();
        let launch_profile_id = active_profile_id.clone();

        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_background: WindowBackgroundAppearance::Blurred,
                titlebar: Some(TitlebarOptions {
                    title: Some("Solar".into()),
                    appears_transparent: cfg!(target_os = "macos"),
                    traffic_light_position: if cfg!(target_os = "macos") {
                        Some(point(px(16.0), px(15.0)))
                    } else {
                        None
                    },
                }),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    let mut browser = SolarBrowser::new_for_profile(
                        rt,
                        eng,
                        launch_profile_id,
                        effective_forced_theme,
                        window,
                        cx,
                    );
                    if let Some(url) = start_url {
                        browser.open_initial_url(url, window, cx);
                    } else {
                        browser.restore_saved_session(window, cx);
                    }
                    if let Some(panel) = start_panel {
                        browser.open_initial_panel(&panel);
                    }
                    browser.focus_handle(cx).focus(window, cx);
                    browser
                })
            },
        )
        .detach_and_log_err(cx);

        cx.activate(true);
    });
}

fn parse_cli_args() -> (Option<String>, Option<ThemeMode>, Option<String>, Option<String>) {
    let mut url = None;
    let mut theme = None;
    let mut panel = None;
    let mut profile = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--url" {
            url = args.next();
        } else if let Some(rest) = arg.strip_prefix("--url=") {
            url = Some(rest.to_owned());
        } else if arg == "--theme" {
            if let Some(val) = args.next() {
                theme = parse_theme_mode(&val);
            }
        } else if let Some(rest) = arg.strip_prefix("--theme=") {
            theme = parse_theme_mode(rest);
        } else if arg == "--panel" {
            panel = args.next();
        } else if let Some(rest) = arg.strip_prefix("--panel=") {
            panel = Some(rest.to_owned());
        } else if arg == "--profile" {
            profile = args.next();
        } else if let Some(rest) = arg.strip_prefix("--profile=") {
            profile = Some(rest.to_owned());
        } else if !arg.starts_with('-') && url.is_none() {
            url = Some(arg);
        }
    }
    (url, theme, panel, profile)
}

fn parse_theme_mode(raw: &str) -> Option<ThemeMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "light" => Some(ThemeMode::Light),
        "dark" => Some(ThemeMode::Dark),
        _ => None,
    }
}
