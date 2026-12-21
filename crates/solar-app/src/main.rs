mod browser;
mod controllers;
mod input;
mod sidebar;
mod theme;
mod viewport;

use std::sync::Arc;

use gpui::{
    App, Bounds, Focusable, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowOptions, point, prelude::*, px, size,
};
use gpui_platform::application;
use solar_engine::BrowserEngine;

use crate::browser::SolarBrowser;
use crate::controllers::ShortcutRegistry;
use crate::input::register_input_keybindings;
use crate::theme::ThemeMode;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "solar_cdp=info,solar_engine=info,solar_agent=info,solar_app=info".into()),
        )
        .init();

    let (initial_url, forced_theme) = parse_cli_args();

    let runtime = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("Failed to initialize Tokio runtime"),
    );

    let engine = BrowserEngine::new_uninitialized();
    let quit_runtime = Arc::clone(&runtime);
    let quit_engine = engine.clone();

    application().run(move |cx: &mut App| {
        cx.on_app_quit(move |_| {
            let rt = Arc::clone(&quit_runtime);
            let eng = quit_engine.clone();
            async move {
                rt.block_on(eng.shutdown());
            }
        })
        .detach();

        register_input_keybindings(cx);
        ShortcutRegistry::bind_all(cx);

        let bounds = Bounds::centered(None, size(px(1440.0), px(920.0)), cx);
        let rt = Arc::clone(&runtime);
        let eng = engine.clone();
        let start_url = initial_url.clone();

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
                    let mut browser = SolarBrowser::new(rt, eng, forced_theme, window, cx);
                    if let Some(url) = start_url {
                        browser.open_initial_url(url, cx);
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

fn parse_cli_args() -> (Option<String>, Option<ThemeMode>) {
    let mut url = None;
    let mut theme = None;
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
        } else if !arg.starts_with('-') && url.is_none() {
            url = Some(arg);
        }
    }
    (url, theme)
}

fn parse_theme_mode(raw: &str) -> Option<ThemeMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "light" => Some(ThemeMode::Light),
        "dark" => Some(ThemeMode::Dark),
        _ => None,
    }
}
