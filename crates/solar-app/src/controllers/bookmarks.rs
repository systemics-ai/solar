use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A persisted user bookmark.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Bookmark {
    pub id: Uuid,
    pub title: String,
    pub url: String,
    pub domain: String,
    pub tag: String,
    pub created_at: DateTime<Utc>,
}

impl Bookmark {
    pub fn new(title: impl Into<String>, url: impl Into<String>, tag: impl Into<String>) -> Self {
        let url_str = url.into();
        let domain = extract_domain(&url_str);
        let raw_title = title.into();
        let title = if raw_title.trim().is_empty() {
            domain.clone()
        } else {
            raw_title
        };
        Self {
            id: Uuid::new_v4(),
            title,
            url: url_str,
            domain,
            tag: tag.into(),
            created_at: Utc::now(),
        }
    }
}

pub struct BookmarkController {
    items: Vec<Bookmark>,
    store_path: PathBuf,
    pub bar_visible: bool,
}

impl BookmarkController {
    #[allow(dead_code)]
    pub fn load_default() -> Self {
        let path = default_bookmarks_path();
        Self::load_from(path)
    }

    pub fn load_for_profile(profile_id: &str) -> Self {
        Self::load_from(solar_agent::profile_data_dir_for(profile_id).join("bookmarks.json"))
    }

    pub fn load_from(store_path: PathBuf) -> Self {
        let items = std::fs::read_to_string(&store_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<Bookmark>>(&raw).ok())
            .filter(|list| !list.is_empty())
            .unwrap_or_else(default_bookmarks);

        Self {
            items,
            store_path,
            bar_visible: false,
        }
    }

    pub fn items(&self) -> &[Bookmark] {
        &self.items
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        let target = normalize_key(url);
        self.items.iter().any(|b| normalize_key(&b.url) == target)
    }

    /// Toggle bookmark status for the given URL. Returns `true` if now bookmarked, `false` if removed.
    pub fn toggle(&mut self, title: &str, url: &str) -> bool {
        if url.is_empty() || url == "solar://newtab" {
            return false;
        }
        let target = normalize_key(url);
        if let Some(idx) = self.items.iter().position(|b| normalize_key(&b.url) == target) {
            self.items.remove(idx);
            self.persist();
            false
        } else {
            self.items.push(Bookmark::new(title, url, "Saved"));
            self.persist();
            true
        }
    }

    #[allow(dead_code)]
    pub fn remove(&mut self, id: Uuid) -> bool {
        let before = self.items.len();
        self.items.retain(|b| b.id != id);
        if self.items.len() != before {
            self.persist();
            true
        } else {
            false
        }
    }

    pub fn toggle_bar(&mut self) -> bool {
        self.bar_visible = !self.bar_visible;
        self.bar_visible
    }

    fn persist(&self) {
        if let Some(parent) = self.store_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.items) {
            let _ = std::fs::write(&self.store_path, json);
        }
    }
}

#[allow(dead_code)]
fn default_bookmarks_path() -> PathBuf {
    solar_agent::active_profile_data_dir().join("bookmarks.json")
}

fn normalize_key(url: &str) -> String {
    url.trim().trim_end_matches('/').to_ascii_lowercase()
}

fn extract_domain(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_owned()))
        .unwrap_or_else(|| url.to_owned())
}

fn default_bookmarks() -> Vec<Bookmark> {
    vec![
        Bookmark::new("GitHub", "https://github.com", "Code"),
        Bookmark::new("Hacker News", "https://news.ycombinator.com", "Feed"),
        Bookmark::new("Rust Docs", "https://doc.rust-lang.org/std/", "Docs"),
        Bookmark::new(
            "Wikipedia",
            "https://en.wikipedia.org/wiki/Main_Page",
            "Research",
        ),
        Bookmark::new("arXiv CS.AI", "https://arxiv.org/list/cs.AI/recent", "Papers"),
        Bookmark::new("GPUI", "https://www.gpui.rs", "UI"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bookmark_controller_toggles_and_persists() {
        let dir = std::env::temp_dir().join(format!("solar-bm-test-{}", Uuid::new_v4()));
        let path = dir.join("bookmarks.json");

        let mut ctrl = BookmarkController::load_from(path.clone());
        assert_eq!(ctrl.items().len(), 6);
        assert!(ctrl.is_bookmarked("https://github.com/"));

        assert!(ctrl.toggle("Example", "https://example.com"));
        assert!(ctrl.is_bookmarked("https://example.com"));

        // Reload from disk and verify persistence
        let reloaded = BookmarkController::load_from(path);
        assert!(reloaded.is_bookmarked("https://example.com"));

        assert!(!ctrl.toggle("Example", "https://example.com"));
        assert!(!ctrl.is_bookmarked("https://example.com"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
