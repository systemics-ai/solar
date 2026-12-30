use std::fs::{OpenOptions, create_dir_all};
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use solar_agent::{
    AgentSpeedProfile, CustomAgentStore, DEFAULT_PROFILE_ID, ExternalCliKind, GUEST_PROFILE_ID,
    HarnessKind, ProviderKind, profile_data_dir_for, sanitize_profile_id, solar_root_data_dir,
};
use uuid::Uuid;

const PROVIDER_FILES_TO_COPY: &[&str] = &[
    "provider_auth.json",
    "custom_endpoints.json",
    "custom_agents.json",
    "swarm_profiles.json",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProfileColor {
    #[default]
    Amber,
    Blue,
    Purple,
    Emerald,
    Rose,
    Cyan,
    Orange,
    Indigo,
    Slate,
}

impl ProfileColor {
    pub const fn all() -> &'static [Self] {
        &[
            Self::Amber,
            Self::Blue,
            Self::Purple,
            Self::Emerald,
            Self::Rose,
            Self::Cyan,
            Self::Orange,
            Self::Indigo,
            Self::Slate,
        ]
    }

    #[allow(dead_code)]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Amber => "Amber",
            Self::Blue => "Blue",
            Self::Purple => "Purple",
            Self::Emerald => "Emerald",
            Self::Rose => "Rose",
            Self::Cyan => "Cyan",
            Self::Orange => "Orange",
            Self::Indigo => "Indigo",
            Self::Slate => "Slate",
        }
    }

    pub const fn swatch_rgb(self, dark: bool) -> u32 {
        match (self, dark) {
            (Self::Amber, true) => 0xF5_A9_39,
            (Self::Amber, false) => 0xC6_74_0C,
            (Self::Blue, true) => 0x4E_9E_FF,
            (Self::Blue, false) => 0x1D_6F_D6,
            (Self::Purple, true) => 0xA9_7C_FF,
            (Self::Purple, false) => 0x6F_3E_D4,
            (Self::Emerald, true) => 0x3D_C1_68,
            (Self::Emerald, false) => 0x1E_84_42,
            (Self::Rose, true) => 0xFF_64_7C,
            (Self::Rose, false) => 0xC8_2D_47,
            (Self::Cyan, true) => 0x38_BD_D8,
            (Self::Cyan, false) => 0x0E_7F_9A,
            (Self::Orange, true) => 0xFF_8C_42,
            (Self::Orange, false) => 0xC9_5B_12,
            (Self::Indigo, true) => 0x7A_8A_FF,
            (Self::Indigo, false) => 0x42_50_CC,
            (Self::Slate, true) => 0x9B_A3_B0,
            (Self::Slate, false) => 0x52_5A_66,
        }
    }

    pub const fn soft_bg_rgba(self, dark: bool) -> u32 {
        let rgb = self.swatch_rgb(dark);
        let alpha = if dark { 0x36 } else { 0x22 };
        (rgb << 8) | alpha
    }

    pub const fn ink_rgb(self, dark: bool) -> u32 {
        if dark {
            match self {
                Self::Amber | Self::Emerald | Self::Cyan | Self::Orange | Self::Slate => 0x14_14_18,
                Self::Blue | Self::Purple | Self::Rose | Self::Indigo => 0xFF_FF_FF,
            }
        } else {
            0xFF_FF_FF
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProfileThemePref {
    #[default]
    System,
    Dark,
    Light,
}

impl ProfileThemePref {
    pub const fn all() -> &'static [Self] {
        &[Self::System, Self::Dark, Self::Light]
    }

    #[allow(dead_code)]
    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_home_url() -> String {
    "solar://newtab".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProfileSettings {
    #[serde(default)]
    pub theme_pref: ProfileThemePref,
    #[serde(default)]
    pub bookmarks_bar_visible: bool,
    #[serde(default = "default_true")]
    pub sidebar_open: bool,
    #[serde(default = "default_true")]
    pub startup_restore_session: bool,
    #[serde(default = "default_home_url")]
    pub home_url: String,
    #[serde(default)]
    pub touch_id_auto_prompt: bool,
    #[serde(default)]
    pub default_speed_profile: AgentSpeedProfile,
    #[serde(default = "default_true")]
    pub include_active_tab_context: bool,
    #[serde(default = "default_true")]
    pub use_feedback_optimization: bool,
    #[serde(default)]
    pub default_provider: Option<ProviderKind>,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub default_harness_slug: Option<String>,
}

impl Default for ProfileSettings {
    fn default() -> Self {
        Self {
            theme_pref: ProfileThemePref::System,
            bookmarks_bar_visible: false,
            sidebar_open: true,
            startup_restore_session: true,
            home_url: default_home_url(),
            touch_id_auto_prompt: false,
            default_speed_profile: AgentSpeedProfile::Fast,
            include_active_tab_context: true,
            use_feedback_optimization: true,
            default_provider: None,
            default_model: None,
            default_harness_slug: None,
        }
    }
}

impl ProfileSettings {
    pub fn path_for_profile(profile_id: &str) -> PathBuf {
        profile_data_dir_for(profile_id).join("profile_settings.json")
    }

    pub fn load_for_profile(profile_id: &str) -> Self {
        if sanitize_profile_id(profile_id) == GUEST_PROFILE_ID {
            return Self {
                startup_restore_session: false,
                ..Self::default()
            };
        }
        Self::load_from(&Self::path_for_profile(profile_id))
    }

    pub fn load_from(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Self>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save_for_profile(&self, profile_id: &str) {
        if sanitize_profile_id(profile_id) == GUEST_PROFILE_ID {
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

pub fn encode_harness_slug(harness: &HarnessKind) -> Option<String> {
    match harness {
        HarnessKind::Freehand => Some("freehand".into()),
        HarnessKind::BrowserAgent => Some("browser_agent".into()),
        HarnessKind::ExternalCli(cli) => Some(format!("cli:{}", cli.binary())),
        HarnessKind::CustomCli(c) => Some(format!("custom:{}", c.id)),
        HarnessKind::Swarm(_) => None,
    }
}

pub fn decode_harness_slug(slug: &str, custom_store: &CustomAgentStore) -> Option<HarnessKind> {
    match slug.trim() {
        "freehand" => Some(HarnessKind::Freehand),
        "browser_agent" => Some(HarnessKind::BrowserAgent),
        s if s.starts_with("cli:") => {
            let bin = &s[4..];
            ExternalCliKind::all()
                .iter()
                .copied()
                .find(|c| c.binary() == bin)
                .map(HarnessKind::ExternalCli)
        }
        s if s.starts_with("custom:") => {
            let id_str = &s[7..];
            let target_id = Uuid::parse_str(id_str).ok()?;
            custom_store
                .agents()
                .iter()
                .find(|a| a.id == target_id)
                .cloned()
                .map(HarnessKind::CustomCli)
        }
        _ => None,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UserProfile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub color: ProfileColor,
    #[serde(default)]
    pub is_ephemeral: bool,
    pub created_at: DateTime<Utc>,
    pub last_used_at: DateTime<Utc>,
}

impl UserProfile {
    pub fn default_profile() -> Self {
        let now = Utc::now();
        Self {
            id: DEFAULT_PROFILE_ID.into(),
            name: "Personal".into(),
            subtitle: "Default Profile".into(),
            color: ProfileColor::Amber,
            is_ephemeral: false,
            created_at: now,
            last_used_at: now,
        }
    }

    pub fn guest_profile() -> Self {
        let now = Utc::now();
        Self {
            id: GUEST_PROFILE_ID.into(),
            name: "Guest".into(),
            subtitle: "Temporary · Nothing saved".into(),
            color: ProfileColor::Slate,
            is_ephemeral: true,
            created_at: now,
            last_used_at: now,
        }
    }

    pub fn monogram(&self) -> String {
        let words: Vec<&str> = self
            .name
            .split_whitespace()
            .filter(|w| w.chars().any(|c| c.is_alphanumeric()))
            .collect();
        if words.len() >= 2 {
            let first = words[0].chars().find(|c| c.is_alphanumeric());
            let second = words[1].chars().find(|c| c.is_alphanumeric());
            let mut out = String::new();
            if let Some(c) = first {
                out.extend(c.to_uppercase());
            }
            if let Some(c) = second {
                out.extend(c.to_uppercase());
            }
            if !out.is_empty() {
                return out;
            }
        }
        let singles: String = self
            .name
            .chars()
            .filter(|c| c.is_alphanumeric())
            .take(2)
            .flat_map(|c| c.to_uppercase())
            .collect();
        if singles.is_empty() {
            "S".into()
        } else {
            singles
        }
    }

    #[allow(dead_code)]
    pub fn data_dir(&self) -> PathBuf {
        profile_data_dir_for(&self.id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedProfileRegistry {
    active_profile_id: String,
    profiles: Vec<UserProfile>,
}

pub struct ProfileRegistry {
    registry_path: PathBuf,
    root_dir: PathBuf,
    active_id: String,
    profiles: Vec<UserProfile>,
}

impl ProfileRegistry {
    #[allow(dead_code)]
    pub fn default_path() -> PathBuf {
        solar_root_data_dir().join("profiles.json")
    }

    pub fn load_default() -> Self {
        let root_dir = solar_root_data_dir();
        Self::load_from(root_dir.join("profiles.json"), root_dir)
    }

    pub fn load_from(registry_path: PathBuf, root_dir: PathBuf) -> Self {
        let parsed = std::fs::read_to_string(&registry_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<PersistedProfileRegistry>(&raw).ok());
        let (mut active_id, mut profiles) = match parsed {
            Some(p) => (sanitize_profile_id(&p.active_profile_id), p.profiles),
            None => (DEFAULT_PROFILE_ID.to_owned(), Vec::new()),
        };

        profiles.retain(|p| {
            let sid = sanitize_profile_id(&p.id);
            !sid.is_empty() && sid != GUEST_PROFILE_ID
        });
        for p in &mut profiles {
            p.id = sanitize_profile_id(&p.id);
        }
        if let Some(pos) = profiles.iter().position(|p| p.id == DEFAULT_PROFILE_ID) {
            if pos != 0 {
                let def = profiles.remove(pos);
                profiles.insert(0, def);
            }
        } else {
            profiles.insert(0, UserProfile::default_profile());
        }

        if active_id == GUEST_PROFILE_ID || !profiles.iter().any(|p| p.id == active_id) {
            active_id = DEFAULT_PROFILE_ID.to_owned();
        }

        Self {
            registry_path,
            root_dir,
            active_id,
            profiles,
        }
    }

    pub fn profiles(&self) -> &[UserProfile] {
        &self.profiles
    }

    pub fn active_id(&self) -> &str {
        &self.active_id
    }

    #[allow(dead_code)]
    pub fn active_profile(&self) -> UserProfile {
        if self.active_id == GUEST_PROFILE_ID {
            return UserProfile::guest_profile();
        }
        self.profiles
            .iter()
            .find(|p| p.id == self.active_id)
            .cloned()
            .unwrap_or_else(UserProfile::default_profile)
    }

    pub fn resolve_selector(&self, raw: &str) -> Option<String> {
        let needle = raw.trim();
        if needle.is_empty() {
            return None;
        }
        if needle.eq_ignore_ascii_case(GUEST_PROFILE_ID) {
            return Some(GUEST_PROFILE_ID.into());
        }
        let slug = sanitize_profile_id(needle);
        if let Some(p) = self.profiles.iter().find(|p| p.id == slug) {
            return Some(p.id.clone());
        }
        self.profiles
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(needle))
            .map(|p| p.id.clone())
    }

    pub fn data_dir_for(&self, profile_id: &str) -> PathBuf {
        let id = sanitize_profile_id(profile_id);
        if id == DEFAULT_PROFILE_ID {
            self.root_dir.clone()
        } else if id == GUEST_PROFILE_ID {
            std::env::temp_dir().join(format!("solar-guest-{}", std::process::id()))
        } else {
            self.root_dir.join("user_profiles").join(id)
        }
    }

    pub fn set_active(&mut self, profile_id: &str) -> bool {
        let id = sanitize_profile_id(profile_id);
        if id == GUEST_PROFILE_ID {
            self.active_id = GUEST_PROFILE_ID.into();
            return true;
        }
        if let Some(profile) = self.profiles.iter_mut().find(|p| p.id == id) {
            profile.last_used_at = Utc::now();
            self.active_id = id;
            self.persist();
            true
        } else {
            false
        }
    }

    pub fn create_profile(
        &mut self,
        name: &str,
        subtitle: &str,
        color: ProfileColor,
        copy_providers_from_id: Option<&str>,
    ) -> UserProfile {
        let clean_name = if name.trim().is_empty() {
            format!("Profile {}", self.profiles.len() + 1)
        } else {
            name.trim().to_owned()
        };
        let clean_subtitle = subtitle.trim().to_owned();
        let slug_base = slugify_name(&clean_name);
        let mut id = slug_base.clone();
        let mut suffix = 2usize;
        while id == DEFAULT_PROFILE_ID
            || id == GUEST_PROFILE_ID
            || self.profiles.iter().any(|p| p.id == id)
        {
            id = format!("{slug_base}-{suffix}");
            suffix += 1;
        }

        let now = Utc::now();
        let profile = UserProfile {
            id: id.clone(),
            name: clean_name,
            subtitle: clean_subtitle,
            color,
            is_ephemeral: false,
            created_at: now,
            last_used_at: now,
        };

        let dst_dir = self.data_dir_for(&id);
        let _ = create_dir_all(&dst_dir);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dst_dir, std::fs::Permissions::from_mode(0o700));
        }

        if let Some(src_id) = copy_providers_from_id {
            let src_dir = self.data_dir_for(src_id);
            for filename in PROVIDER_FILES_TO_COPY {
                let src = src_dir.join(filename);
                if src.is_file() {
                    let dst = dst_dir.join(filename);
                    let _ = std::fs::copy(&src, &dst);
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ =
                            std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o600));
                    }
                }
            }
        }

        self.profiles.push(profile.clone());
        self.persist();
        profile
    }

    pub fn update_profile(
        &mut self,
        profile_id: &str,
        name: &str,
        subtitle: &str,
        color: ProfileColor,
    ) -> bool {
        let id = sanitize_profile_id(profile_id);
        if id == GUEST_PROFILE_ID {
            return false;
        }
        let Some(p) = self.profiles.iter_mut().find(|p| p.id == id) else {
            return false;
        };
        let trimmed_name = name.trim();
        if !trimmed_name.is_empty() {
            p.name = trimmed_name.to_owned();
        }
        p.subtitle = subtitle.trim().to_owned();
        p.color = color;
        p.last_used_at = Utc::now();
        self.persist();
        true
    }

    pub fn delete_profile(&mut self, profile_id: &str) -> bool {
        let id = sanitize_profile_id(profile_id);
        if id == DEFAULT_PROFILE_ID || id == GUEST_PROFILE_ID {
            return false;
        }
        let before = self.profiles.len();
        self.profiles.retain(|p| p.id != id);
        if self.profiles.len() == before {
            return false;
        }
        let data_dir = self.data_dir_for(&id);
        if data_dir.exists() {
            let _ = std::fs::remove_dir_all(&data_dir);
        }
        let cef_sub = self
            .root_dir
            .join("Profiles")
            .join("cef-default")
            .join(format!("solar_profile_{id}"));
        if cef_sub.exists() {
            let _ = std::fs::remove_dir_all(&cef_sub);
        }
        if self.active_id == id {
            self.active_id = DEFAULT_PROFILE_ID.into();
        }
        self.persist();
        true
    }

    pub fn cleanup_guest_dir() {
        let guest_dir = profile_data_dir_for(GUEST_PROFILE_ID);
        if guest_dir.exists() {
            let _ = std::fs::remove_dir_all(guest_dir);
        }
    }

    fn persist(&self) {
        let persisted_active = if self.active_id == GUEST_PROFILE_ID {
            DEFAULT_PROFILE_ID.to_owned()
        } else {
            self.active_id.clone()
        };
        let payload = PersistedProfileRegistry {
            active_profile_id: persisted_active,
            profiles: self.profiles.clone(),
        };
        if let Ok(json) = serde_json::to_string_pretty(&payload) {
            write_private_atomic(&self.registry_path, json.as_bytes());
        }
    }
}

fn slugify_name(name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_owned();
    if trimmed.is_empty() {
        format!("profile-{}", &Uuid::new_v4().simple().to_string()[..6])
    } else {
        trimmed
    }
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
    fn user_profile_monogram_derives_clean_initials() {
        let mut p = UserProfile::default_profile();
        p.name = "Personal".into();
        assert_eq!(p.monogram(), "PE");

        p.name = "Work Account".into();
        assert_eq!(p.monogram(), "WA");

        p.name = "  Client — Ops  ".into();
        assert_eq!(p.monogram(), "CO");

        p.name = "!!!".into();
        assert_eq!(p.monogram(), "S");
    }

    #[test]
    fn profile_registry_crud_provider_copy_and_isolation() {
        let root = std::env::temp_dir().join(format!("solar-profiles-test-{}", Uuid::new_v4()));
        let reg_path = root.join("profiles.json");
        let mut reg = ProfileRegistry::load_from(reg_path.clone(), root.clone());

        assert_eq!(reg.profiles().len(), 1);
        assert_eq!(reg.active_id(), DEFAULT_PROFILE_ID);
        assert!(!reg.delete_profile(DEFAULT_PROFILE_ID));

        // Seed provider files on default profile
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("provider_auth.json"), r#"{"gemini":{"ok":true}}"#).unwrap();
        std::fs::write(root.join("custom_endpoints.json"), r#"[{"name":"Local"}]"#).unwrap();

        // Create isolated profile (no providers copied)
        let isolated = reg.create_profile("Client A", "QA Sandbox", ProfileColor::Blue, None);
        assert_eq!(isolated.id, "client-a");
        assert!(!reg.data_dir_for(&isolated.id).join("provider_auth.json").exists());

        // Create profile copying providers from default
        let work = reg.create_profile(
            "Work",
            "Engineering",
            ProfileColor::Emerald,
            Some(DEFAULT_PROFILE_ID),
        );
        assert_eq!(work.id, "work");
        assert!(reg.data_dir_for(&work.id).join("provider_auth.json").is_file());
        assert!(reg.data_dir_for(&work.id).join("custom_endpoints.json").is_file());

        // Update profile metadata and switch active
        assert!(reg.update_profile(&work.id, "Work Prod", "Platform", ProfileColor::Purple));
        assert!(reg.set_active(&work.id));
        assert_eq!(reg.resolve_selector("work prod").as_deref(), Some("work"));
        assert_eq!(reg.resolve_selector("GUEST").as_deref(), Some(GUEST_PROFILE_ID));

        // Reload registry from disk and verify persistence
        let reloaded = ProfileRegistry::load_from(reg_path, root.clone());
        assert_eq!(reloaded.active_id(), "work");
        assert_eq!(reloaded.profiles().len(), 3);
        assert_eq!(reloaded.active_profile().name, "Work Prod");
        assert_eq!(reloaded.active_profile().color, ProfileColor::Purple);

        // ProfileSettings round-trip
        let settings_path = reloaded.data_dir_for("work").join("profile_settings.json");
        let settings = ProfileSettings {
            theme_pref: ProfileThemePref::Light,
            bookmarks_bar_visible: true,
            sidebar_open: false,
            startup_restore_session: false,
            home_url: "https://example.com".into(),
            touch_id_auto_prompt: true,
            default_speed_profile: AgentSpeedProfile::Deep,
            include_active_tab_context: false,
            use_feedback_optimization: false,
            default_provider: Some(ProviderKind::OpenAi),
            default_model: Some("gpt-5.2".into()),
            default_harness_slug: Some("freehand".into()),
        };
        settings.save_to(&settings_path);
        assert_eq!(ProfileSettings::load_from(&settings_path), settings);

        // Delete active secondary profile -> falls back to default & deletes folder
        let work_dir = reloaded.data_dir_for("work");
        let mut reg_del = reloaded;
        let cef_sub = root
            .join("Profiles")
            .join("cef-default")
            .join("solar_profile_work");
        std::fs::create_dir_all(&cef_sub).unwrap();
        assert!(reg_del.delete_profile("work"));
        assert_eq!(reg_del.active_id(), DEFAULT_PROFILE_ID);
        assert!(!work_dir.exists());
        assert!(!cef_sub.exists());

        let _ = std::fs::remove_dir_all(&root);
    }
}
