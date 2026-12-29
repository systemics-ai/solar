use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TabId(pub Uuid);

impl TabId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for TabId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for TabId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabColor {
    Grey,
    Blue,
    Red,
    Yellow,
    Green,
    Pink,
    Purple,
    Cyan,
    Orange,
}

impl TabColor {
    pub const ALL: &'static [TabColor] = &[
        Self::Grey,
        Self::Blue,
        Self::Red,
        Self::Yellow,
        Self::Green,
        Self::Pink,
        Self::Purple,
        Self::Cyan,
        Self::Orange,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            Self::Grey => "Grey",
            Self::Blue => "Blue",
            Self::Red => "Red",
            Self::Yellow => "Yellow",
            Self::Green => "Green",
            Self::Pink => "Pink",
            Self::Purple => "Purple",
            Self::Cyan => "Cyan",
            Self::Orange => "Orange",
        }
    }

    pub fn swatch_rgb(&self, dark: bool) -> u32 {
        match (self, dark) {
            (Self::Grey, true) => 0xDA_DC_E0,
            (Self::Blue, true) => 0x8A_B4_F8,
            (Self::Red, true) => 0xF2_8B_82,
            (Self::Yellow, true) => 0xFD_D6_63,
            (Self::Green, true) => 0x81_C9_95,
            (Self::Pink, true) => 0xFF_8B_CB,
            (Self::Purple, true) => 0xC5_8A_F9,
            (Self::Cyan, true) => 0x78_D9_EC,
            (Self::Orange, true) => 0xFC_AD_70,
            (Self::Grey, false) => 0x5F_63_68,
            (Self::Blue, false) => 0x1A_73_E8,
            (Self::Red, false) => 0xD9_30_25,
            (Self::Yellow, false) => 0xE3_74_00,
            (Self::Green, false) => 0x18_80_38,
            (Self::Pink, false) => 0xD0_18_84,
            (Self::Purple, false) => 0x93_34_E6,
            (Self::Cyan, false) => 0x00_7B_83,
            (Self::Orange, false) => 0xE8_71_0A,
        }
    }

    pub fn tint_rgba(&self, dark: bool) -> u32 {
        (self.swatch_rgb(dark) << 8) | if dark { 0x2E } else { 0x22 }
    }

    pub fn active_tint_rgba(&self, dark: bool) -> u32 {
        (self.swatch_rgb(dark) << 8) | if dark { 0x44 } else { 0x34 }
    }

    pub fn border_rgba(&self, dark: bool) -> u32 {
        (self.swatch_rgb(dark) << 8) | if dark { 0x88 } else { 0x7A }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TabGroupId(pub Uuid);

impl TabGroupId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for TabGroupId {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabGroup {
    pub id: TabGroupId,
    pub name: String,
    pub color: TabColor,
    #[serde(default)]
    pub collapsed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TabLifecycle {
    Active,
    Background,
    /// Tab is suspended to save RAM; Chromium target is recreated lazily on focus/agent access.
    Hibernated,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabInfo {
    pub id: TabId,
    pub title: String,
    pub url: String,
    pub is_loading: bool,
    pub lifecycle: TabLifecycle,
    pub target_id: Option<String>,
    pub session_id: Option<String>,
    pub last_active_at: DateTime<Utc>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub color: Option<TabColor>,
    #[serde(default)]
    pub group_id: Option<TabGroupId>,
}

fn title_case_ascii(raw: &str) -> String {
    let mut out = String::new();
    for (idx, part) in raw.split(['-', '_']).filter(|s| !s.is_empty()).enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() {
        raw.to_owned()
    } else {
        out
    }
}

fn brand_from_url(raw_url: &str) -> Option<(String, String)> {
    let parsed = url::Url::parse(raw_url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host == "localhost" || host == "127.0.0.1" {
        return Some(("localhost".into(), "Localhost".into()));
    }
    let mut h = host.as_str();
    for prefix in [
        "www.", "m.", "mobile.", "app.", "docs.", "mail.", "console.", "api.", "news.",
    ] {
        if let Some(stripped) = h.strip_prefix(prefix) {
            h = stripped;
            break;
        }
    }
    let mut labels: Vec<&str> = h.split('.').filter(|s| !s.is_empty()).collect();
    if labels.len() >= 3
        && matches!(
            (labels[labels.len() - 2], labels[labels.len() - 1]),
            ("co", "uk") | ("com", "au") | ("co", "jp") | ("org", "uk")
        )
    {
        labels.truncate(labels.len() - 2);
    } else if labels.len() >= 2 {
        labels.pop();
    }
    let stem = (*labels.last()?).to_owned();
    let display = match stem.as_str() {
        "github" => "GitHub".into(),
        "gitlab" => "GitLab".into(),
        "youtube" => "YouTube".into(),
        "openai" => "OpenAI".into(),
        "chatgpt" => "ChatGPT".into(),
        "openrouter" => "OpenRouter".into(),
        "huggingface" => "Hugging Face".into(),
        "stackoverflow" => "Stack Overflow".into(),
        "cloudflare" => "Cloudflare".into(),
        "linkedin" => "LinkedIn".into(),
        "hackernews" | "ycombinator" => "Hacker News".into(),
        "nytimes" => "NYTimes".into(),
        "bestbuy" => "Best Buy".into(),
        "1password" => "1Password".into(),
        "docs" if host.ends_with(".rs") => "Docs.rs".into(),
        _ => title_case_ascii(&stem),
    };
    Some((stem, display))
}

fn category_for_tab(tab: &TabInfo, stem: Option<&str>) -> Option<(&'static str, TabColor)> {
    let url_l = tab.url.to_ascii_lowercase();
    let title_l = tab.title.to_ascii_lowercase();
    let s = stem.unwrap_or("");

    let is_docs = url_l.contains("docs.")
        || url_l.contains("/docs")
        || title_l.contains("documentation")
        || title_l.contains("reference")
        || title_l.contains("guide");

    if matches!(
        s,
        "openai"
            | "chatgpt"
            | "gemini"
            | "claude"
            | "huggingface"
            | "openrouter"
            | "ollama"
            | "arxiv"
            | "replicate"
            | "fal"
    ) || ["llm", "model", "agent", "prompt", "benchmark"]
        .iter()
        .any(|kw| title_l.contains(kw))
    {
        return Some(("AI", TabColor::Purple));
    }
    if matches!(
        s,
        "amazon" | "ebay" | "bestbuy" | "newegg" | "walmart" | "etsy" | "shopify" | "target"
    ) || (s == "apple" && url_l.contains("/shop"))
        || ["price", "buy ", "cart", "deal", "shipping"]
            .iter()
            .any(|kw| title_l.contains(kw))
    {
        return Some(("Shopping", TabColor::Orange));
    }
    if matches!(
        s,
        "youtube" | "twitch" | "netflix" | "spotify" | "vimeo" | "soundcloud"
    ) || ["video", "watch", "music", "podcast"]
        .iter()
        .any(|kw| title_l.contains(kw))
    {
        return Some(("Media", TabColor::Red));
    }
    if matches!(
        s,
        "x" | "twitter" | "reddit" | "ycombinator" | "linkedin" | "discord" | "threads" | "bsky"
    ) {
        return Some(("Social", TabColor::Pink));
    }
    if matches!(
        s,
        "gmail" | "notion" | "linear" | "jira" | "figma" | "slack" | "miro"
    ) || (s == "google"
        && ["mail.", "docs.", "drive.", "calendar."]
            .iter()
            .any(|p| url_l.contains(p)))
    {
        return Some(("Work", TabColor::Green));
    }
    if matches!(
        s,
        "github"
            | "gitlab"
            | "bitbucket"
            | "stackoverflow"
            | "crates"
            | "rust-lang"
            | "npmjs"
            | "vercel"
            | "cloudflare"
            | "localhost"
            | "mdn"
            | "mozilla"
    ) || url_l.contains("docs.rs")
        || [
            "pull request",
            "commit",
            "cargo",
            "rust",
            "typescript",
            "api",
            "docs",
        ]
        .iter()
        .any(|kw| title_l.contains(kw))
    {
        if is_docs {
            return Some(("Docs", TabColor::Cyan));
        }
        return Some(("Dev", TabColor::Blue));
    }
    None
}

fn color_for_brand(stem: &str, existing_group_count: usize) -> TabColor {
    match stem {
        "github" | "gitlab" | "bitbucket" | "stackoverflow" | "crates" | "rust-lang"
        | "localhost" | "mdn" => TabColor::Blue,
        "youtube" | "netflix" | "twitch" => TabColor::Red,
        "openai" | "chatgpt" | "huggingface" | "openrouter" | "arxiv" => TabColor::Purple,
        "amazon" | "ebay" | "bestbuy" | "etsy" | "shopify" => TabColor::Orange,
        "spotify" | "notion" | "linear" | "figma" | "gmail" => TabColor::Green,
        "reddit" | "x" | "twitter" | "linkedin" | "discord" => TabColor::Pink,
        "cloudflare" => TabColor::Cyan,
        _ => TabColor::ALL[(existing_group_count + 1) % TabColor::ALL.len()],
    }
}

fn shared_title_keyword(tabs: &[&TabInfo]) -> Option<String> {
    use std::collections::{HashMap, HashSet};
    const STOPWORDS: &[&str] = &[
        "start", "page", "home", "with", "from", "that", "this", "your", "search", "google",
        "http", "https", "html", "specs", "review", "guide", "docs", "official", "login",
        "sign", "about", "news", "blog", "index", "untitled", "newtab",
    ];
    let mut counts: HashMap<String, (usize, String)> = HashMap::new();
    for tab in tabs {
        let mut seen = HashSet::new();
        for tok in tab
            .title
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| w.len() >= 4)
        {
            let lower = tok.to_ascii_lowercase();
            if STOPWORDS.contains(&lower.as_str()) {
                continue;
            }
            if seen.insert(lower.clone()) {
                let entry = counts
                    .entry(lower)
                    .or_insert_with(|| (0, title_case_ascii(tok)));
                entry.0 += 1;
            }
        }
    }
    let mut best: Option<(String, usize, String)> = None;
    for (lower, (count, display)) in counts {
        if count >= 2 {
            let replace = match &best {
                None => true,
                Some((_, best_count, best_disp)) => {
                    count > *best_count || (count == *best_count && display.len() > best_disp.len())
                }
            };
            if replace {
                best = Some((lower, count, display));
            }
        }
    }
    best.map(|(_, _, mut disp)| {
        if disp.chars().count() > 16 {
            disp = disp.chars().take(16).collect();
        }
        disp
    })
}

/// Automatically derives a clean group name and calibrated Chrome-style color from a set of tabs.
pub fn auto_name_and_color_for_tabs(
    tabs: &[&TabInfo],
    existing_group_count: usize,
) -> (String, TabColor) {
    let cycled = TabColor::ALL[(existing_group_count + 1) % TabColor::ALL.len()];
    let web_tabs: Vec<&TabInfo> = tabs
        .iter()
        .copied()
        .filter(|t| t.url != "solar://newtab")
        .collect();
    if web_tabs.is_empty() {
        return (format!("Group {}", existing_group_count + 1), cycled);
    }

    let brands: Vec<Option<(String, String)>> =
        web_tabs.iter().map(|t| brand_from_url(&t.url)).collect();
    if brands.iter().all(|b| b.is_some()) {
        let first_stem = &brands[0].as_ref().unwrap().0;
        let first_disp = &brands[0].as_ref().unwrap().1;
        if brands
            .iter()
            .all(|b| b.as_ref().is_some_and(|(s, _)| s == first_stem))
        {
            return (
                first_disp.clone(),
                color_for_brand(first_stem, existing_group_count),
            );
        }
    }

    let mut cat_counts: std::collections::HashMap<(&'static str, TabColor), usize> =
        std::collections::HashMap::new();
    let mut docs_hits = 0usize;
    for (tab, brand) in web_tabs.iter().zip(brands.iter()) {
        let url_l = tab.url.to_ascii_lowercase();
        let title_l = tab.title.to_ascii_lowercase();
        if url_l.contains("docs.")
            || url_l.contains("/docs")
            || title_l.contains("documentation")
            || title_l.contains("reference")
            || title_l.contains("guide")
        {
            docs_hits += 1;
        }
        let stem = brand.as_ref().map(|(s, _)| s.as_str());
        if let Some(cat) = category_for_tab(tab, stem) {
            let bucket = if cat.0 == "Docs" {
                ("Dev", TabColor::Blue)
            } else {
                cat
            };
            *cat_counts.entry(bucket).or_insert(0) += 1;
        }
    }
    let majority_cat = cat_counts
        .into_iter()
        .max_by_key(|((name, _), c)| (*c, *name))
        .filter(|(_, c)| *c * 2 >= web_tabs.len())
        .map(|(cat, _)| {
            if cat.0 == "Dev" && docs_hits * 2 > web_tabs.len() {
                ("Docs", TabColor::Cyan)
            } else {
                cat
            }
        });

    if web_tabs.len() >= 2
        && let Some(keyword) = shared_title_keyword(&web_tabs)
    {
        let color = majority_cat.map(|(_, c)| c).unwrap_or(cycled);
        return (keyword, color);
    }

    if let Some((cat_name, cat_color)) = majority_cat {
        return (cat_name.to_owned(), cat_color);
    }

    if let Some(Some((_, display))) = brands.first() {
        return (display.clone(), cycled);
    }

    (format!("Group {}", existing_group_count + 1), cycled)
}

/// Enforces tab strip invariants:
/// 1. Pinned tabs never belong to a group and always sit first in their relative order.
/// 2. Orphaned `group_id`s are cleared.
/// 3. Tabs belonging to the same group are kept strictly contiguous in relative order.
/// 4. Empty groups are pruned.
pub fn normalize_tab_strip_order(tabs: &mut Vec<TabInfo>, groups: &mut Vec<TabGroup>) {
    use std::collections::HashSet;
    let valid_groups: HashSet<TabGroupId> = groups.iter().map(|g| g.id).collect();
    for tab in tabs.iter_mut() {
        if tab.pinned {
            tab.group_id = None;
        } else if let Some(gid) = tab.group_id
            && !valid_groups.contains(&gid)
        {
            tab.group_id = None;
        }
    }

    let original = std::mem::take(tabs);
    let mut pinned = Vec::new();
    let mut unpinned = Vec::new();
    for tab in original {
        if tab.pinned {
            pinned.push(tab);
        } else {
            unpinned.push(tab);
        }
    }

    let mut ordered_unpinned = Vec::with_capacity(unpinned.len());
    let mut taken = vec![false; unpinned.len()];
    for i in 0..unpinned.len() {
        if taken[i] {
            continue;
        }
        let gid = unpinned[i].group_id;
        taken[i] = true;
        ordered_unpinned.push(unpinned[i].clone());
        if let Some(group_id) = gid {
            for j in (i + 1)..unpinned.len() {
                if !taken[j] && unpinned[j].group_id == Some(group_id) {
                    taken[j] = true;
                    ordered_unpinned.push(unpinned[j].clone());
                }
            }
        }
    }

    tabs.extend(pinned);
    tabs.extend(ordered_unpinned);
    groups.retain(|g| tabs.iter().any(|t| t.group_id == Some(g.id)));
}

/// Returns all unpinned tab IDs except `keep_id`.
pub fn tabs_to_close_others(tabs: &[TabInfo], keep_id: TabId) -> Vec<TabId> {
    tabs.iter()
        .filter(|t| !t.pinned && t.id != keep_id)
        .map(|t| t.id)
        .collect()
}

/// Returns all unpinned tab IDs located to the right of `anchor_id`.
pub fn tabs_to_close_right(tabs: &[TabInfo], anchor_id: TabId) -> Vec<TabId> {
    let Some(idx) = tabs.iter().position(|t| t.id == anchor_id) else {
        return Vec::new();
    };
    tabs.iter()
        .skip(idx + 1)
        .filter(|t| !t.pinned)
        .map(|t| t.id)
        .collect()
}

/// Returns all unpinned tab IDs located to the left of `anchor_id`.
pub fn tabs_to_close_left(tabs: &[TabInfo], anchor_id: TabId) -> Vec<TabId> {
    let Some(idx) = tabs.iter().position(|t| t.id == anchor_id) else {
        return Vec::new();
    };
    tabs.iter()
        .take(idx)
        .filter(|t| !t.pinned)
        .map(|t| t.id)
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageLink {
    pub text: String,
    pub href: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InteractiveElement {
    pub tag: String,
    pub role: String,
    pub label: String,
    pub selector: String,
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageContext {
    pub tab_id: TabId,
    pub url: String,
    pub title: String,
    pub text_excerpt: String,
    pub links: Vec<PageLink>,
    pub interactive_elements: Vec<InteractiveElement>,
    pub ax_summary: String,
}

/// Smart omnibox URL normalization: handles explicit schemes, localhost/domain names,
/// `solar://` internal pages, and natural-language search queries.
pub fn normalize_omnibox_input(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "solar://newtab" {
        return "solar://newtab".to_owned();
    }
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("about:")
        || trimmed.starts_with("data:")
        || trimmed.starts_with("file://")
        || trimmed.starts_with("solar://")
    {
        return trimmed.to_owned();
    }
    let looks_like_host = !trimmed.contains(' ')
        && (trimmed.contains('.')
            || trimmed.starts_with("localhost")
            || trimmed.starts_with("127.0.0.1"));
    if looks_like_host {
        if trimmed.starts_with("localhost") || trimmed.starts_with("127.0.0.1") {
            return format!("http://{trimmed}");
        }
        return format!("https://{trimmed}");
    }

    let encoded: String = url::form_urlencoded::byte_serialize(trimmed.as_bytes()).collect();
    format!("https://www.google.com/search?q={encoded}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_tab(title: &str, url: &str, pinned: bool, group_id: Option<TabGroupId>) -> TabInfo {
        TabInfo {
            id: TabId::new(),
            title: title.into(),
            url: url.into(),
            is_loading: false,
            lifecycle: TabLifecycle::Background,
            target_id: None,
            session_id: None,
            last_active_at: Utc::now(),
            pinned,
            muted: false,
            color: None,
            group_id,
        }
    }

    #[test]
    fn auto_name_and_color_infers_brand_topic_category_and_fallback() {
        let gh1 = mk_tab("PR #1", "https://github.com/org/repo/pull/1", false, None);
        let gh2 = mk_tab("Issues", "https://github.com/org/repo/issues", false, None);
        assert_eq!(
            auto_name_and_color_for_tabs(&[&gh1, &gh2], 0),
            ("GitHub".into(), TabColor::Blue)
        );

        let docs_rs = mk_tab("tokio - Rust", "https://docs.rs/tokio/latest/tokio/", false, None);
        assert_eq!(
            auto_name_and_color_for_tabs(&[&gh1, &docs_rs], 0),
            ("Dev".into(), TabColor::Blue)
        );

        let b1 = mk_tab("Bambu P1S Specs", "https://bambulab.com/p1s", false, None);
        let b2 = mk_tab("Bambu P2S Review", "https://techreview.example/p2s", false, None);
        let (b_name, _) = auto_name_and_color_for_tabs(&[&b1, &b2], 0);
        assert_eq!(b_name, "Bambu");

        let s1 = mk_tab("Cart", "https://www.amazon.com/cart", false, None);
        let s2 = mk_tab("Deals", "https://www.bestbuy.com/deals", false, None);
        assert_eq!(
            auto_name_and_color_for_tabs(&[&s1, &s2], 0),
            ("Shopping".into(), TabColor::Orange)
        );

        let nt1 = mk_tab("Start Page", "solar://newtab", false, None);
        let nt2 = mk_tab("Start Page", "solar://newtab", false, None);
        assert_eq!(
            auto_name_and_color_for_tabs(&[&nt1, &nt2], 0),
            ("Group 1".into(), TabColor::Blue)
        );
    }

    #[test]
    fn normalize_tab_strip_enforces_pins_contiguity_and_prunes_empty_groups() {
        let g1 = TabGroup {
            id: TabGroupId::new(),
            name: "Dev".into(),
            color: TabColor::Blue,
            collapsed: false,
        };
        let empty = TabGroup {
            id: TabGroupId::new(),
            name: "Empty".into(),
            color: TabColor::Red,
            collapsed: false,
        };
        let t1 = mk_tab("One", "https://a.example", false, Some(g1.id));
        let t2 = mk_tab("Two", "https://b.example", false, None);
        let t3 = mk_tab("Pin", "https://pin.example", true, Some(g1.id));
        let t4 = mk_tab("Three", "https://c.example", false, Some(g1.id));
        let ids = (t1.id, t2.id, t3.id, t4.id);

        let mut tabs = vec![t1, t2, t3, t4];
        let mut groups = vec![g1.clone(), empty];
        normalize_tab_strip_order(&mut tabs, &mut groups);

        assert_eq!(
            tabs.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![ids.2, ids.0, ids.3, ids.1]
        );
        assert!(tabs[0].pinned && tabs[0].group_id.is_none());
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].id, g1.id);
    }

    #[test]
    fn bulk_close_helpers_skip_pinned_tabs() {
        let p = mk_tab("Pin", "https://pin.example", true, None);
        let a = mk_tab("A", "https://a.example", false, None);
        let b = mk_tab("B", "https://b.example", false, None);
        let c = mk_tab("C", "https://c.example", false, None);
        let tabs = vec![p.clone(), a.clone(), b.clone(), c.clone()];

        assert_eq!(tabs_to_close_others(&tabs, b.id), vec![a.id, c.id]);
        assert_eq!(tabs_to_close_right(&tabs, a.id), vec![b.id, c.id]);
        assert_eq!(tabs_to_close_left(&tabs, c.id), vec![a.id, b.id]);
        assert!(tabs_to_close_left(&tabs, a.id).is_empty());
        assert!(tabs_to_close_right(&tabs, c.id).is_empty());
    }
}
