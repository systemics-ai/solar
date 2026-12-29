pub mod bridge;
pub mod chromium;
pub mod frame;
pub mod tabs;

pub use bridge::{BrowserEngine, DownloadEvent, EngineStatus, NativeCommand};
pub use chromium::{ChromiumConfig, ChromiumHost, EngineError, discover_chromium_binary};
pub use frame::ViewportFrame;
pub use solar_cdp::{KeyEventType, MouseButtonKind, MouseEventType};
pub use tabs::{
    InteractiveElement, PageContext, PageLink, TabColor, TabGroup, TabGroupId, TabId, TabInfo,
    TabLifecycle, auto_name_and_color_for_tabs, normalize_omnibox_input,
    normalize_tab_strip_order, tabs_to_close_left, tabs_to_close_others, tabs_to_close_right,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_omnibox_queries_and_urls() {
        assert_eq!(normalize_omnibox_input(""), "solar://newtab");
        assert_eq!(normalize_omnibox_input("github.com"), "https://github.com");
        assert_eq!(
            normalize_omnibox_input("localhost:3000/api"),
            "http://localhost:3000/api"
        );
        assert_eq!(
            normalize_omnibox_input("https://rust-lang.org"),
            "https://rust-lang.org"
        );
        assert_eq!(
            normalize_omnibox_input("data:text/html,<h1>Hi</h1>"),
            "data:text/html,<h1>Hi</h1>"
        );
        assert_eq!(
            normalize_omnibox_input("rust gpui browser"),
            "https://www.google.com/search?q=rust+gpui+browser"
        );
    }

    #[tokio::test]
    async fn engine_manages_tabs_and_hibernation_offline() {
        let engine = BrowserEngine::new_uninitialized();
        let (tabs, active) = engine.tabs().await;
        assert_eq!(tabs.len(), 1);
        assert!(active.is_some());

        let second = engine.open_tab("https://example.com", false).await.unwrap();
        assert_eq!(second.lifecycle, TabLifecycle::Hibernated);
        let (tabs, _) = engine.tabs().await;
        assert_eq!(tabs.len(), 2);

        engine.close_tab(second.id).await.unwrap();
        let (tabs, _) = engine.tabs().await;
        assert_eq!(tabs.len(), 1);
    }

    #[test]
    fn monotonic_frame_seq_rejects_stale_and_duplicate_frames() {
        use std::sync::atomic::AtomicU64;
        let published = AtomicU64::new(0);
        assert!(bridge::try_claim_frame_seq(&published, 1));
        assert!(bridge::try_claim_frame_seq(&published, 5));
        // Duplicate and out-of-order older frames must be dropped
        assert!(!bridge::try_claim_frame_seq(&published, 5));
        assert!(!bridge::try_claim_frame_seq(&published, 3));
        assert!(!bridge::try_claim_frame_seq(&published, 4));
        // Strictly newer frame succeeds
        assert!(bridge::try_claim_frame_seq(&published, 6));
    }

    #[test]
    fn chromium_config_defaults_to_retina_scale_on_macos() {
        let cfg = ChromiumConfig::default();
        if cfg!(target_os = "macos") {
            assert!((cfg.device_scale_factor - 2.0).abs() < f64::EPSILON);
        } else {
            assert!(cfg.device_scale_factor >= 1.0);
        }
    }

    #[tokio::test]
    async fn engine_supports_native_cef_mode_and_tab_sync() {
        let engine = BrowserEngine::new_uninitialized();
        assert!(!engine.is_native_mode().await);
        let profile = std::env::temp_dir().join("solar-test-cef-profile");
        engine
            .attach_native_cef_host(0, "Chrome/158.0.0.0".into(), profile.clone())
            .await;
        assert!(engine.is_native_mode().await);
        let status = engine.status().await;
        assert!(status.connected);
        assert_eq!(status.browser_version, "Chrome/158.0.0.0");
        assert!(status.cdp_ws_url.is_none());
        assert!(engine.check_host_health_and_recover().await);

        let tab = TabInfo {
            id: TabId::new(),
            title: "Example".into(),
            url: "https://example.com".into(),
            is_loading: false,
            lifecycle: TabLifecycle::Active,
            target_id: None,
            session_id: None,
            last_active_at: chrono::Utc::now(),
            pinned: false,
            muted: false,
            color: None,
            group_id: None,
        };
        let tid = tab.id;
        engine.sync_native_tabs(vec![tab], Some(tid)).await;
        let active = engine.active_tab().await.unwrap();
        assert_eq!(active.url, "https://example.com");

        engine.shutdown_native().await;
        assert!(!engine.is_native_mode().await);
        assert!(!engine.status().await.connected);
    }

    #[tokio::test]
    async fn native_control_http_server_health_and_open_tab_dispatch() {
        let engine = BrowserEngine::new_uninitialized();
        let mut rx = engine.register_native_command_sink().await;
        let profile = std::env::temp_dir().join("solar-test-cef-ctrl");
        engine
            .attach_native_cef_host(0, "Chrome/158.0.0.0".into(), profile)
            .await;

        let ctrl = engine
            .status()
            .await
            .control_http_url
            .expect("control_http_url should be bound");
        let token = engine
            .control_token()
            .await
            .expect("control_token should be generated");

        let client = reqwest::Client::new();
        let health: serde_json::Value = client
            .get(format!("{ctrl}/health"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(health["ok"], true);
        assert_eq!(health["native_cef"], true);

        // Missing bearer token must be rejected with 401
        let unauth = client
            .post(format!("{ctrl}/tabs/open"))
            .json(&serde_json::json!({ "url": "https://example.org" }))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status().as_u16(), 401);

        let unauth_agent = client
            .get(format!("{ctrl}/agent/status"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth_agent.status().as_u16(), 401);

        let authed_agent = client
            .get(format!("{ctrl}/agent/status"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(authed_agent.status().as_u16(), 200);
        let agent_json: serde_json::Value = authed_agent.json().await.unwrap();
        assert_eq!(agent_json["running"], false);

        // Browser cross-origin request must be rejected with 403 even with a valid token
        let csrf = client
            .post(format!("{ctrl}/tabs/open"))
            .bearer_auth(&token)
            .header("Origin", "https://evil.example")
            .json(&serde_json::json!({ "url": "https://example.org" }))
            .send()
            .await
            .unwrap();
        assert_eq!(csrf.status().as_u16(), 403);

        let opened: serde_json::Value = client
            .post(format!("{ctrl}/tabs/open"))
            .bearer_auth(&token)
            .json(&serde_json::json!({ "url": "https://example.org" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(opened["url"], "https://example.org");

        match rx.try_recv().expect("should dispatch OpenTab command") {
            NativeCommand::OpenTab { url, activate, .. } => {
                assert_eq!(url, "https://example.org");
                assert!(activate);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        engine.shutdown_native().await;
    }
}
