use std::collections::HashSet;
use std::fs::{OpenOptions, create_dir_all};
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use solar_engine::{TabColor, TabGroup, TabGroupId, TabId, TabInfo};

const MAX_SAVED_TABS: usize = 30;
const MAX_HISTORY_ENTRIES: usize = 500;
const MAX_RECENTLY_CLOSED: usize = 25;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedTabEntry {
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub color: Option<TabColor>,
    #[serde(default)]
    pub group_id: Option<TabGroupId>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedPaneSizes {
    #[serde(default)]
    pub agent_sidebar_width: Option<u32>,
    #[serde(default)]
    pub agent_composer_height: Option<u32>,
    #[serde(default)]
    pub model_dropdown_height: Option<u32>,
    #[serde(default)]
    pub model_dropdown_height_pinned: bool,
    #[serde(default)]
    pub passwords_width: Option<u32>,
    #[serde(default)]
    pub passwords_height: Option<u32>,
    #[serde(default)]
    pub passwords_height_pinned: bool,
    #[serde(default)]
    pub downloads_width: Option<u32>,
    #[serde(default)]
    pub downloads_height: Option<u32>,
    #[serde(default)]
    pub downloads_height_pinned: bool,
    #[serde(default)]
    pub find_bar_width: Option<u32>,
    #[serde(default)]
    pub permission_width: Option<u32>,
    #[serde(default)]
    pub login_banner_width: Option<u32>,
    #[serde(default)]
    pub profiles_width: Option<u32>,
    #[serde(default)]
    pub profiles_height: Option<u32>,
    #[serde(default)]
    pub profiles_height_pinned: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedSession {
    pub tabs: Vec<SavedTabEntry>,
    pub active_index: usize,
    #[serde(default)]
    pub groups: Vec<TabGroup>,
    #[serde(default)]
    pub pane_sizes: SavedPaneSizes,
}

impl SavedSession {
    #[allow(dead_code)]
    pub fn default_path() -> PathBuf {
        solar_data_dir().join("session.json")
    }

    pub fn path_for_profile(profile_id: &str) -> PathBuf {
        solar_agent::profile_data_dir_for(profile_id).join("session.json")
    }

    #[allow(dead_code)]
    pub fn load_default() -> Self {
        Self::load_from(&Self::default_path())
    }

    pub fn load_for_profile(profile_id: &str) -> Self {
        if solar_agent::sanitize_profile_id(profile_id) == solar_agent::GUEST_PROFILE_ID {
            return Self::default();
        }
        Self::load_from(&Self::path_for_profile(profile_id))
    }

    pub fn load_from(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Self>(&raw).ok())
            .map(|mut s| {
                s.tabs.retain(|t| is_persistable_tab_url(&t.url));
                s.tabs.truncate(MAX_SAVED_TABS);
                if s.active_index >= s.tabs.len() {
                    s.active_index = 0;
                }
                let referenced: HashSet<TabGroupId> =
                    s.tabs.iter().filter_map(|t| t.group_id).collect();
                s.groups.retain(|g| referenced.contains(&g.id));
                s
            })
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub fn from_tabs(tabs: &[(String, String)], active_index: usize) -> Self {
        let mut filtered: Vec<SavedTabEntry> = tabs
            .iter()
            .filter(|(url, _)| is_persistable_tab_url(url))
            .take(MAX_SAVED_TABS)
            .map(|(url, title)| SavedTabEntry {
                url: url.clone(),
                title: title.clone(),
                pinned: false,
                muted: false,
                color: None,
                group_id: None,
            })
            .collect();
        if filtered.is_empty() {
            filtered.push(SavedTabEntry {
                url: "solar://newtab".into(),
                title: "Start Page".into(),
                pinned: false,
                muted: false,
                color: None,
                group_id: None,
            });
        }
        let clamped_active = active_index.min(filtered.len().saturating_sub(1));
        Self {
            tabs: filtered,
            active_index: clamped_active,
            groups: Vec::new(),
            pane_sizes: SavedPaneSizes::default(),
        }
    }

    pub fn from_tab_infos(
        tabs: &[TabInfo],
        groups: &[TabGroup],
        active_tab: Option<TabId>,
    ) -> Self {
        let mut filtered = Vec::new();
        let mut active_index = 0usize;
        for tab in tabs.iter().filter(|t| is_persistable_tab_url(&t.url)).take(MAX_SAVED_TABS) {
            if Some(tab.id) == active_tab {
                active_index = filtered.len();
            }
            filtered.push(SavedTabEntry {
                url: tab.url.clone(),
                title: tab.title.clone(),
                pinned: tab.pinned,
                muted: tab.muted,
                color: tab.color,
                group_id: if tab.pinned { None } else { tab.group_id },
            });
        }
        if filtered.is_empty() {
            filtered.push(SavedTabEntry {
                url: "solar://newtab".into(),
                title: "Start Page".into(),
                pinned: false,
                muted: false,
                color: None,
                group_id: None,
            });
            active_index = 0;
        }
        let referenced: HashSet<TabGroupId> = filtered.iter().filter_map(|t| t.group_id).collect();
        let kept_groups = groups
            .iter()
            .filter(|g| referenced.contains(&g.id))
            .cloned()
            .collect();
        Self {
            tabs: filtered,
            active_index,
            groups: kept_groups,
            pane_sizes: SavedPaneSizes::default(),
        }
    }

    pub fn with_pane_sizes(mut self, pane_sizes: SavedPaneSizes) -> Self {
        self.pane_sizes = pane_sizes;
        self
    }

    #[allow(dead_code)]
    pub fn save_default(&self) {
        self.save_to(&Self::default_path());
    }

    pub fn save_for_profile(&self, profile_id: &str) {
        if solar_agent::sanitize_profile_id(profile_id) == solar_agent::GUEST_PROFILE_ID {
            return;
        }
        self.save_to(&Self::path_for_profile(profile_id));
    }

    pub fn save_to(&self, path: &Path) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            write_private_atomic(path, json.as_bytes());
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HistoryEntry {
    pub url: String,
    pub title: String,
    pub visited_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct HistoryController {
    path: PathBuf,
    pub entries: Vec<HistoryEntry>,
    pub recently_closed: Vec<String>,
}

impl HistoryController {
    #[allow(dead_code)]
    pub fn default_path() -> PathBuf {
        solar_data_dir().join("history.json")
    }

    pub fn path_for_profile(profile_id: &str) -> PathBuf {
        solar_agent::profile_data_dir_for(profile_id).join("history.json")
    }

    #[allow(dead_code)]
    pub fn load_default() -> Self {
        Self::load_from(Self::default_path())
    }

    pub fn load_for_profile(profile_id: &str) -> Self {
        Self::load_from(Self::path_for_profile(profile_id))
    }

    pub fn load_from(path: PathBuf) -> Self {
        let entries = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<HistoryEntry>>(&raw).ok())
            .unwrap_or_default();
        Self {
            path,
            entries,
            recently_closed: Vec::new(),
        }
    }

    pub fn record_visit(&mut self, url: &str, title: &str) {
        let Some(clean_url) = sanitize_history_url(url) else {
            return;
        };
        if self
            .entries
            .last()
            .is_some_and(|last| last.url == clean_url)
        {
            if let Some(last) = self.entries.last_mut()
                && !title.trim().is_empty()
                && last.title != title
            {
                last.title = title.trim().to_owned();
                self.save();
            }
            return;
        }
        self.entries.push(HistoryEntry {
            url: clean_url,
            title: title.trim().to_owned(),
            visited_at: Utc::now(),
        });
        if self.entries.len() > MAX_HISTORY_ENTRIES {
            let excess = self.entries.len() - MAX_HISTORY_ENTRIES;
            self.entries.drain(0..excess);
        }
        self.save();
    }

    pub fn push_closed_tab(&mut self, url: &str) {
        let Some(clean_url) = sanitize_history_url(url) else {
            return;
        };
        self.recently_closed.push(clean_url);
        if self.recently_closed.len() > MAX_RECENTLY_CLOSED {
            self.recently_closed.remove(0);
        }
    }

    pub fn pop_closed_tab(&mut self) -> Option<String> {
        self.recently_closed.pop()
    }

    pub fn clear_all(&mut self) {
        self.entries.clear();
        self.recently_closed.clear();
        let _ = std::fs::remove_file(&self.path);
    }

    fn save(&self) {
        if let Ok(json) = serde_json::to_string_pretty(&self.entries) {
            write_private_atomic(&self.path, json.as_bytes());
        }
    }
}

pub fn is_persistable_tab_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed == "solar://newtab"
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
}

fn sanitize_history_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return None;
    }
    let mut parsed = url::Url::parse(trimmed).ok()?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        let _ = parsed.set_username("");
        let _ = parsed.set_password(None);
    }
    Some(parsed.to_string())
}

#[allow(dead_code)]
fn solar_data_dir() -> PathBuf {
    solar_agent::active_profile_data_dir()
}

fn write_private_atomic(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        let _ = create_dir_all(parent);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut opts = OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    if let Ok(mut file) = opts.open(&tmp) {
        let ok = file.write_all(bytes).is_ok() && file.flush().is_ok();
        drop(file);
        if ok {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
            }
            let _ = std::fs::rename(&tmp, path);
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_roundtrip_filters_unsafe_and_data_urls() {
        let tmp = std::env::temp_dir().join(format!("solar-session-{}.json", uuid::Uuid::new_v4()));
        let session = SavedSession::from_tabs(
            &[
                ("https://example.com".into(), "Example".into()),
                ("data:text/html,<h1>Hi</h1>".into(), "Data".into()),
                ("javascript:alert(1)".into(), "JS".into()),
                ("about:blank".into(), "Blank".into()),
                ("solar://newtab".into(), "Start Page".into()),
            ],
            5,
        );
        assert_eq!(session.tabs.len(), 2);
        assert_eq!(session.active_index, 1);
        session.save_to(&tmp);

        let loaded = SavedSession::load_from(&tmp);
        assert_eq!(loaded, session);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn history_deduplicates_strips_userinfo_caps_and_tracks_closed_tabs() {
        let tmp = std::env::temp_dir().join(format!("solar-history-{}.json", uuid::Uuid::new_v4()));
        let mut hist = HistoryController::load_from(tmp.clone());

        hist.record_visit("https://user:secret@example.com/a", "A");
        hist.record_visit("https://example.com/a", "A Updated");
        hist.record_visit("solar://newtab", "Start Page");
        hist.record_visit("data:text/html,hi", "Data");
        assert_eq!(hist.entries.len(), 1);
        assert_eq!(hist.entries[0].url, "https://example.com/a");
        assert_eq!(hist.entries[0].title, "A Updated");

        for i in 0..(MAX_HISTORY_ENTRIES + 10) {
            hist.record_visit(&format!("https://example.com/{i}"), "P");
        }
        assert_eq!(hist.entries.len(), MAX_HISTORY_ENTRIES);

        hist.push_closed_tab("data:text/html,skip");
        hist.push_closed_tab("https://github.com");
        assert_eq!(hist.pop_closed_tab().as_deref(), Some("https://github.com/"));
        assert!(hist.pop_closed_tab().is_none());

        hist.clear_all();
        assert!(hist.entries.is_empty());
        assert!(!tmp.exists());
    }

    #[test]
    fn session_roundtrip_preserves_tab_groups_colors_and_pins() {
        let tmp = std::env::temp_dir().join(format!("solar-session-grp-{}.json", uuid::Uuid::new_v4()));
        let g_keep = TabGroup {
            id: TabGroupId::new(),
            name: "Dev".into(),
            color: TabColor::Blue,
            collapsed: true,
        };
        let g_unused = TabGroup {
            id: TabGroupId::new(),
            name: "Unused".into(),
            color: TabColor::Red,
            collapsed: false,
        };
        let t_pin = TabInfo {
            id: TabId::new(),
            title: "Docs".into(),
            url: "https://docs.rs".into(),
            is_loading: false,
            lifecycle: solar_engine::TabLifecycle::Background,
            target_id: None,
            session_id: None,
            last_active_at: Utc::now(),
            pinned: true,
            muted: true,
            color: Some(TabColor::Cyan),
            group_id: Some(g_keep.id),
        };
        let t_skip = TabInfo {
            id: TabId::new(),
            title: "Data".into(),
            url: "data:text/html,hi".into(),
            is_loading: false,
            lifecycle: solar_engine::TabLifecycle::Background,
            target_id: None,
            session_id: None,
            last_active_at: Utc::now(),
            pinned: false,
            muted: false,
            color: None,
            group_id: Some(g_unused.id),
        };
        let t_grp = TabInfo {
            id: TabId::new(),
            title: "GitHub".into(),
            url: "https://github.com".into(),
            is_loading: false,
            lifecycle: solar_engine::TabLifecycle::Active,
            target_id: None,
            session_id: None,
            last_active_at: Utc::now(),
            pinned: false,
            muted: false,
            color: Some(TabColor::Purple),
            group_id: Some(g_keep.id),
        };
        let saved = SavedSession::from_tab_infos(
            &[t_pin, t_skip, t_grp.clone()],
            &[g_keep.clone(), g_unused],
            Some(t_grp.id),
        );
        assert_eq!(saved.tabs.len(), 2);
        assert_eq!(saved.active_index, 1);
        assert!(saved.tabs[0].pinned && saved.tabs[0].muted && saved.tabs[0].group_id.is_none());
        assert_eq!(saved.tabs[0].color, Some(TabColor::Cyan));
        assert_eq!(saved.tabs[1].group_id, Some(g_keep.id));
        assert_eq!(saved.groups, vec![g_keep]);
        saved.save_to(&tmp);

        let loaded = SavedSession::load_from(&tmp);
        assert_eq!(loaded, saved);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn session_roundtrip_preserves_pane_sizes() {
        let tmp = std::env::temp_dir().join(format!("solar-session-panes-{}.json", uuid::Uuid::new_v4()));
        let sizes = SavedPaneSizes {
            agent_sidebar_width: Some(520),
            agent_composer_height: Some(120),
            model_dropdown_height: Some(320),
            model_dropdown_height_pinned: true,
            passwords_width: Some(460),
            passwords_height: Some(540),
            passwords_height_pinned: true,
            downloads_width: Some(410),
            downloads_height: Some(390),
            downloads_height_pinned: true,
            find_bar_width: Some(420),
            permission_width: Some(360),
            login_banner_width: Some(400),
            profiles_width: Some(450),
            profiles_height: Some(640),
            profiles_height_pinned: true,
        };
        let saved = SavedSession::from_tabs(&[("https://example.com".into(), "Example".into())], 0)
            .with_pane_sizes(sizes.clone());
        saved.save_to(&tmp);

        let loaded = SavedSession::load_from(&tmp);
        assert_eq!(loaded.pane_sizes, sizes);

        // Legacy session.json without pane_sizes deserializes cleanly to defaults.
        let legacy = r#"{"tabs":[{"url":"https://example.com","title":"Example"}],"active_index":0}"#;
        std::fs::write(&tmp, legacy).unwrap();
        let legacy_loaded = SavedSession::load_from(&tmp);
        assert_eq!(legacy_loaded.pane_sizes, SavedPaneSizes::default());
        let _ = std::fs::remove_file(&tmp);
    }
}
