pub mod bridge;
pub mod chromium;
pub mod frame;
pub mod tabs;

pub use bridge::{BrowserEngine, DownloadEvent, EngineStatus};
pub use chromium::{ChromiumConfig, ChromiumHost, EngineError, discover_chromium_binary};
pub use frame::ViewportFrame;
pub use solar_cdp::{KeyEventType, MouseButtonKind, MouseEventType};
pub use tabs::{
    InteractiveElement, PageContext, PageLink, TabId, TabInfo, TabLifecycle,
    normalize_omnibox_input,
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
}
