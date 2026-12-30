use std::path::PathBuf;
use std::sync::{OnceLock, RwLock};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::swarm::{SwarmConfig, SwarmNodeStatus, SwarmTier};

pub const DEFAULT_PROFILE_ID: &str = "default";
pub const GUEST_PROFILE_ID: &str = "guest";

static ACTIVE_PROFILE_ID: OnceLock<RwLock<String>> = OnceLock::new();

fn active_profile_cell() -> &'static RwLock<String> {
    ACTIVE_PROFILE_ID.get_or_init(|| RwLock::new(DEFAULT_PROFILE_ID.to_owned()))
}

pub fn sanitize_profile_id(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if cleaned.is_empty() {
        DEFAULT_PROFILE_ID.to_owned()
    } else {
        cleaned.to_ascii_lowercase()
    }
}

pub fn solar_root_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Solar")
}

pub fn profile_data_dir_for(profile_id: &str) -> PathBuf {
    let id = sanitize_profile_id(profile_id);
    if id == DEFAULT_PROFILE_ID {
        solar_root_data_dir()
    } else if id == GUEST_PROFILE_ID {
        std::env::temp_dir().join(format!("solar-guest-{}", std::process::id()))
    } else {
        solar_root_data_dir().join("user_profiles").join(id)
    }
}

pub fn active_profile_id() -> String {
    active_profile_cell()
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| DEFAULT_PROFILE_ID.to_owned())
}

pub fn set_active_profile_id(profile_id: &str) {
    let sanitized = sanitize_profile_id(profile_id);
    if let Ok(mut g) = active_profile_cell().write() {
        *g = sanitized;
    }
}

pub fn active_profile_data_dir() -> PathBuf {
    profile_data_dir_for(&active_profile_id())
}

/// Build a platform-appropriate `PATH` that includes standard developer & CLI locations
/// (e.g. Homebrew/`~/.local/bin` on Unix, WinGet/`%APPDATA%\npm`/`~/.bun/bin` on Windows)
/// which GUI apps launched outside login shells may not inherit.
pub fn enriched_shell_path() -> String {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let home = dirs::home_dir();

    #[cfg(windows)]
    {
        if let Some(ref h) = home {
            dirs.push(h.join(".local").join("bin"));
            dirs.push(h.join(".bun").join("bin"));
            dirs.push(h.join(".cargo").join("bin"));
        }
        if let Ok(appdata) = std::env::var("APPDATA") {
            dirs.push(PathBuf::from(appdata).join("npm"));
        }
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let local_p = PathBuf::from(local);
            dirs.push(local_p.join("Microsoft").join("WinGet").join("Links"));
            dirs.push(
                local_p
                    .join("Programs")
                    .join("Microsoft VS Code")
                    .join("bin"),
            );
        }
        if let Ok(pf) = std::env::var("ProgramFiles") {
            let pf_p = PathBuf::from(pf);
            dirs.push(pf_p.join("nodejs"));
            dirs.push(pf_p.join("Git").join("cmd"));
            dirs.push(pf_p.join("Docker").join("Docker").join("resources").join("bin"));
        }
        if let Ok(current) = std::env::var("PATH") {
            for part in std::env::split_paths(&current) {
                if !part.as_os_str().is_empty() && !dirs.contains(&part) {
                    dirs.push(part);
                }
            }
        }
        if let Ok(sys_root) = std::env::var("SystemRoot") {
            let sys32 = PathBuf::from(sys_root).join("System32");
            if !dirs.contains(&sys32) {
                dirs.push(sys32);
            }
        }
        return std::env::join_paths(dirs)
            .map(|os| os.to_string_lossy().into_owned())
            .unwrap_or_default();
    }

    #[cfg(not(windows))]
    {
        if let Some(ref h) = home {
            dirs.push(h.join(".local/bin"));
            dirs.push(h.join(".bun/bin"));
            dirs.push(h.join(".cargo/bin"));
            dirs.push(h.join(".npm-global/bin"));
            dirs.push(h.join(".volta/bin"));
            dirs.push(h.join(".fnm/current/bin"));
            // Include latest nvm node bin if present
            let nvm_versions = h.join(".nvm/versions/node");
            if let Ok(entries) = std::fs::read_dir(&nvm_versions) {
                let mut versions: Vec<PathBuf> = entries
                    .filter_map(|e| e.ok().map(|e| e.path().join("bin")))
                    .filter(|p| p.is_dir())
                    .collect();
                versions.sort();
                if let Some(latest) = versions.pop() {
                    dirs.push(latest);
                }
            }
        }

        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/opt/homebrew/sbin"));
        dirs.push(PathBuf::from("/usr/local/bin"));

        if let Ok(current) = std::env::var("PATH") {
            for part in std::env::split_paths(&current) {
                if !part.as_os_str().is_empty() && !dirs.contains(&part) {
                    dirs.push(part);
                }
            }
        }

        for sys in ["/usr/bin", "/bin", "/usr/sbin", "/sbin"] {
            let p = PathBuf::from(sys);
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }

        std::env::join_paths(dirs)
            .map(|os| os.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin".into())
    }
}

/// Candidate filenames to probe for an executable name on a directory.
#[cfg(any(windows, test))]
fn cli_candidate_names_for_windows(name: &str) -> Vec<String> {
    if std::path::Path::new(name).extension().is_some() {
        vec![name.to_owned()]
    } else {
        vec![
            format!("{name}.exe"),
            format!("{name}.cmd"),
            format!("{name}.bat"),
            name.to_owned(),
        ]
    }
}

/// Resolve an executable binary name across the enriched developer `PATH`.
pub fn resolve_cli_binary(name: &str) -> Option<PathBuf> {
    let path_str = enriched_shell_path();
    for dir in std::env::split_paths(&path_str) {
        #[cfg(windows)]
        {
            for cand in cli_candidate_names_for_windows(name) {
                let candidate = dir.join(cand);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        #[cfg(not(windows))]
        {
            let candidate = dir.join(name);
            if candidate.is_file() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if let Ok(meta) = std::fs::metadata(&candidate)
                        && meta.permissions().mode() & 0o111 != 0
                    {
                        return Some(candidate);
                    }
                }
                #[cfg(not(unix))]
                {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

/// Locate the native `solar-mcp` binary (bundle sibling first, then PATH, then `~/.local/bin`).
pub fn resolve_solar_mcp_binary() -> Option<PathBuf> {
    let bin_name = format!("solar-mcp{}", std::env::consts::EXE_SUFFIX);
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(&bin_name);
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    if let Some(found) = resolve_cli_binary("solar-mcp") {
        return Some(found);
    }
    dirs::home_dir()
        .map(|h| h.join(".local").join("bin").join(&bin_name))
        .filter(|p| p.is_file())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ModelCatalogSource {
    LiveApi,
    CliDiscovery,
    LocalRuntime,
    Fallback,
}

impl ModelCatalogSource {
    pub fn label(&self) -> &'static str {
        match self {
            Self::LiveApi => "Live API",
            Self::CliDiscovery => "CLI",
            Self::LocalRuntime => "Local",
            Self::Fallback => "Default",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DiscoveredModel {
    pub id: String,
    pub label: String,
    pub source: ModelCatalogSource,
}

impl DiscoveredModel {
    pub fn new(id: impl Into<String>, label: impl Into<String>, source: ModelCatalogSource) -> Self {
        let id = id.into().trim().to_owned();
        let label_raw = label.into();
        let label = if label_raw.trim().is_empty() {
            id.rsplit('/').next().unwrap_or(&id).to_owned()
        } else {
            label_raw.trim().to_owned()
        };
        Self { id, label, source }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ModelDiscoveryTarget {
    Provider(ProviderKind),
    CustomEndpoint {
        id: Uuid,
        name: String,
        base_url: String,
        api_key: String,
    },
    ExternalCli(ExternalCliKind),
}

impl ModelDiscoveryTarget {
    pub fn cache_key(&self) -> String {
        match self {
            Self::Provider(p) => format!("provider:{}", p.slug()),
            Self::CustomEndpoint { id, .. } => format!("custom:{id}"),
            Self::ExternalCli(cli) => format!("cli:{}", cli.binary()),
        }
    }

    pub fn display_name(&self) -> String {
        match self {
            Self::Provider(p) => p.label().to_owned(),
            Self::CustomEndpoint { name, .. } => name.clone(),
            Self::ExternalCli(cli) => cli.label().to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelSelection {
    Unselected,
    Discovered {
        provider_key: String,
        model: DiscoveredModel,
    },
}

impl ModelSelection {
    pub fn model_id(&self) -> Option<&str> {
        match self {
            Self::Unselected => None,
            Self::Discovered { model, .. } => Some(&model.id),
        }
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Unselected => "Select model",
            Self::Discovered { model, .. } => &model.label,
        }
    }
}

pub fn is_disallowed_model_id(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    lower.contains("claude") || lower.contains("anthropic")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AgentSpeedProfile {
    #[default]
    Fast,
    Balanced,
    Deep,
}

impl AgentSpeedProfile {
    pub fn all() -> &'static [AgentSpeedProfile] {
        &[Self::Fast, Self::Balanced, Self::Deep]
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Fast => "Fast",
            Self::Balanced => "Balanced",
            Self::Deep => "Deep",
        }
    }

    pub fn effort_flag(&self) -> &'static str {
        match self {
            Self::Fast => "low",
            Self::Balanced => "medium",
            Self::Deep => "high",
        }
    }

    pub fn agy_model(&self) -> &'static str {
        match self {
            Self::Fast => "gemini-4-carbon-low",
            Self::Balanced => "gemini-4-carbon-medium",
            Self::Deep => "gemini-4-neon-high",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExternalCliKind {
    Antigravity,
    Codex,
    GeminiCli,
}

impl ExternalCliKind {
    pub fn all() -> &'static [ExternalCliKind] {
        &[Self::Antigravity, Self::Codex, Self::GeminiCli]
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Antigravity => "Antigravity CLI",
            Self::Codex => "Codex CLI",
            Self::GeminiCli => "Gemini CLI",
        }
    }

    pub fn binary(&self) -> &'static str {
        match self {
            Self::Antigravity => "agy",
            Self::Codex => "codex",
            Self::GeminiCli => "gemini",
        }
    }

    pub fn resolve_binary(&self) -> Option<PathBuf> {
        resolve_cli_binary(self.binary())
    }

    pub fn is_installed(&self) -> bool {
        self.resolve_binary().is_some()
    }
}

/// A user-defined custom CLI agent with custom binary and CLI flags/options.
/// Supports `{prompt}`, `{url}`, `{cdp_url}`, and `{context_file}` placeholders in `args_template`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomCliAgent {
    pub id: Uuid,
    pub name: String,
    pub binary: String,
    pub args_template: String,
}

impl CustomCliAgent {
    pub fn new(
        name: impl Into<String>,
        binary: impl Into<String>,
        args_template: impl Into<String>,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: name.into().trim().to_owned(),
            binary: binary.into().trim().to_owned(),
            args_template: args_template.into().trim().to_owned(),
        }
    }

    pub fn resolve_binary(&self) -> Option<PathBuf> {
        let bin = self.binary.trim();
        if bin.is_empty() {
            return None;
        }
        if bin.contains('/') || bin.contains('\\') || bin.starts_with('~') {
            let expanded = if let Some(rest) = bin
                .strip_prefix("~/")
                .or_else(|| bin.strip_prefix("~\\"))
            {
                dirs::home_dir()
                    .map(|h| h.join(rest))
                    .unwrap_or_else(|| PathBuf::from(bin))
            } else {
                PathBuf::from(bin)
            };
            return expanded.is_file().then_some(expanded);
        }
        resolve_cli_binary(bin)
    }

    pub fn is_installed(&self) -> bool {
        self.resolve_binary().is_some()
    }

    /// Expand `args_template` into argv tokens, substituting `{prompt}`, `{url}`, `{cdp_url}`,
    /// and `{context_file}`. If `{prompt}` does not appear, appends the prompt as the final arg.
    pub fn build_args(
        &self,
        prompt: &str,
        url: &str,
        cdp_url: &str,
        context_file: &str,
    ) -> Vec<String> {
        let raw_tokens = split_shell_args(&self.args_template);
        let mut saw_prompt = false;
        let mut args: Vec<String> = raw_tokens
            .into_iter()
            .map(|tok| {
                if tok.contains("{prompt}") {
                    saw_prompt = true;
                }
                tok.replace("{prompt}", prompt)
                    .replace("{url}", url)
                    .replace("{cdp_url}", cdp_url)
                    .replace("{context_file}", context_file)
            })
            .collect();
        if !saw_prompt {
            args.push(prompt.to_owned());
        }
        args
    }
}

/// Minimal quote-aware shell argument splitter (supports single quotes, double quotes, and `\` escapes).
pub fn split_shell_args(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for ch in input.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' if !in_single => escaped = true,
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            c if c.is_whitespace() && !in_single && !in_double => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Persistent JSON store for user-defined `CustomCliAgent` definitions.
pub struct CustomAgentStore {
    path: PathBuf,
    agents: Vec<CustomCliAgent>,
}

impl CustomAgentStore {
    pub fn default_path() -> PathBuf {
        active_profile_data_dir().join("custom_agents.json")
    }

    pub fn path_for_profile(profile_id: &str) -> PathBuf {
        profile_data_dir_for(profile_id).join("custom_agents.json")
    }

    pub fn load_default() -> Self {
        Self::load_from(Self::default_path())
    }

    pub fn load_for_profile(profile_id: &str) -> Self {
        Self::load_from(Self::path_for_profile(profile_id))
    }

    pub fn load_from(path: PathBuf) -> Self {
        let agents = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<CustomCliAgent>>(&raw).ok())
            .unwrap_or_default();
        Self { path, agents }
    }

    pub fn agents(&self) -> &[CustomCliAgent] {
        &self.agents
    }

    pub fn add(&mut self, agent: CustomCliAgent) -> CustomCliAgent {
        self.agents.push(agent.clone());
        self.persist();
        agent
    }

    pub fn remove(&mut self, id: Uuid) -> bool {
        let before = self.agents.len();
        self.agents.retain(|a| a.id != id);
        if self.agents.len() != before {
            self.persist();
            true
        } else {
            false
        }
    }

    fn persist(&self) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.agents) {
            let _ = std::fs::write(&self.path, json);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HarnessKind {
    /// Microsoft Research Freehand-inspired minimalist harness:
    /// single bash tool + editable transcript.jsonl + live resource meter + minimal prompt.
    Freehand,
    /// Structured tool-use browser agent driving tabs/DOM/input via typed CDP tools.
    BrowserAgent,
    /// Delegates to an installed external agent CLI with SOLAR_CDP_URL & tab context injected.
    ExternalCli(ExternalCliKind),
    /// User-defined custom CLI agent with custom binary and CLI arguments/options.
    CustomCli(CustomCliAgent),
    /// Multi-agent hierarchical swarm orchestrating parallel specialist workers.
    Swarm(SwarmConfig),
}

impl HarnessKind {
    pub fn label(&self) -> String {
        match self {
            Self::Freehand => "Freehand".into(),
            Self::BrowserAgent => "Browser Agent".into(),
            Self::ExternalCli(cli) => cli.label().into(),
            Self::CustomCli(custom) => custom.name.clone(),
            Self::Swarm(cfg) => format!("Swarm · {}", cfg.name),
        }
    }

    pub fn short_description(&self) -> String {
        match self {
            Self::Freehand => "Minimalist bash + editable transcript.jsonl + live meter".into(),
            Self::BrowserAgent => {
                "Structured CDP browser automation (click, type, DOM, tabs)".into()
            }
            Self::ExternalCli(_) => {
                "External CLI harness with SOLAR_CDP_URL & page context".into()
            }
            Self::CustomCli(custom) => {
                if custom.args_template.is_empty() {
                    format!("Custom CLI: {}", custom.binary)
                } else {
                    format!("{} {}", custom.binary, custom.args_template)
                }
            }
            Self::Swarm(cfg) => format!(
                "{} · {} workers",
                cfg.hierarchy.label(),
                cfg.enabled_workers().len()
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProviderKind {
    OpenAi,
    Gemini,
    OpenRouter,
    Kimi,
    DeepSeek,
    Zai,
    Qwen,
    Ollama,
    CustomOpenAi,
    BuiltInLocal,
}

impl ProviderKind {
    pub fn all() -> &'static [ProviderKind] {
        &[
            Self::Gemini,
            Self::OpenAi,
            Self::OpenRouter,
            Self::Kimi,
            Self::DeepSeek,
            Self::Zai,
            Self::Qwen,
            Self::Ollama,
            Self::CustomOpenAi,
            Self::BuiltInLocal,
        ]
    }

    pub fn oauth_providers() -> &'static [ProviderKind] {
        &[
            Self::Gemini,
            Self::OpenAi,
            Self::OpenRouter,
            Self::Kimi,
            Self::DeepSeek,
            Self::Zai,
            Self::Qwen,
        ]
    }

    pub fn slug(&self) -> &'static str {
        match self {
            Self::OpenAi => "chatgpt",
            Self::Gemini => "gemini",
            Self::OpenRouter => "openrouter",
            Self::Kimi => "kimi",
            Self::DeepSeek => "deepseek",
            Self::Zai => "zai",
            Self::Qwen => "qwen",
            Self::Ollama => "ollama",
            Self::CustomOpenAi => "openai_compat",
            Self::BuiltInLocal => "local",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::OpenAi => "ChatGPT",
            Self::Gemini => "Gemini",
            Self::OpenRouter => "OpenRouter",
            Self::Kimi => "Kimi",
            Self::DeepSeek => "DeepSeek",
            Self::Zai => "Z.ai",
            Self::Qwen => "Qwen",
            Self::Ollama => "Ollama",
            Self::CustomOpenAi => "OpenAI-Compatible",
            Self::BuiltInLocal => "Local",
        }
    }

    pub fn default_model(&self) -> &'static str {
        self.available_models()[0]
    }

    pub fn available_models(&self) -> &'static [&'static str] {
        match self {
            Self::OpenAi => &[
                "gpt-5.2",
                "gpt-5-mini",
                "gpt-4.1",
                "gpt-4.1-mini",
                "o3",
                "o4-mini",
            ],
            Self::Gemini => &[
                "gemini-2.5-pro",
                "gemini-2.5-flash",
                "gemini-4-neon-high",
                "gemini-4-carbon-high",
            ],
            Self::OpenRouter => &[
                "openai/gpt-5.2",
                "google/gemini-2.5-pro",
                "deepseek/deepseek-chat",
                "qwen/qwen3-coder",
                "moonshotai/kimi-k2",
                "z-ai/glm-4.7",
                "openrouter/auto",
            ],
            Self::Kimi => &["kimi-for-coding", "kimi-k2-0711-preview", "moonshot-v1-128k"],
            Self::DeepSeek => &["deepseek-chat", "deepseek-reasoner"],
            Self::Zai => &["glm-4.7", "glm-4.5-air", "glm-4-plus"],
            Self::Qwen => &["qwen3-coder-plus", "qwen-plus", "qwen-max", "qwen3-235b-a22b"],
            Self::Ollama => &["qwen3:14b", "llama3.2", "deepseek-r1"],
            Self::CustomOpenAi => &["gpt-4.1", "llama-3.3-70b-versatile", "local-model"],
            Self::BuiltInLocal => &["solar-local-planner"],
        }
    }

    pub fn base_url(&self) -> &'static str {
        match self {
            Self::OpenAi => "https://api.openai.com/v1",
            Self::Gemini => "https://generativelanguage.googleapis.com/v1beta",
            Self::OpenRouter => "https://openrouter.ai/api/v1",
            // US / International endpoints for Kimi, DeepSeek, Z.ai, and Qwen
            Self::Kimi => "https://api.moonshot.ai/v1",
            Self::DeepSeek => "https://api.deepseek.com/v1",
            Self::Zai => "https://api.z.ai/api/paas/v4",
            Self::Qwen => "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
            Self::Ollama => "http://127.0.0.1:11434/v1",
            Self::CustomOpenAi => "http://127.0.0.1:1234/v1",
            Self::BuiltInLocal => "",
        }
    }

    pub fn signin_url(&self) -> &'static str {
        match self {
            Self::OpenAi => "https://platform.openai.com/api-keys",
            Self::Gemini => "https://aistudio.google.com/apikey",
            Self::OpenRouter => "https://openrouter.ai/settings/keys",
            Self::Kimi => "https://platform.moonshot.ai/console/api-keys",
            Self::DeepSeek => "https://platform.deepseek.com/api_keys",
            Self::Zai => "https://z.ai/manage-apikey/apikey-list",
            Self::Qwen => "https://modelstudio.console.alibabacloud.com/?tab=playground#/api-key",
            Self::Ollama => "http://127.0.0.1:11434",
            Self::CustomOpenAi => "http://127.0.0.1:1234/v1",
            Self::BuiltInLocal => "solar://newtab",
        }
    }

    pub fn supports_native_pkce_oauth(&self) -> bool {
        matches!(self, Self::Gemini | Self::Kimi | Self::Qwen | Self::OpenRouter)
    }

    pub fn oauth_endpoints(&self) -> Option<(&'static str, &'static str, &'static str)> {
        match self {
            Self::Gemini => Some((
                "https://accounts.google.com/o/oauth2/v2/auth",
                "https://oauth2.googleapis.com/token",
                "https://www.googleapis.com/auth/generative-language.retriever openid email",
            )),
            Self::OpenAi => Some((
                "https://auth.openai.com/oauth/authorize",
                "https://auth.openai.com/oauth/token",
                "openid profile email offline_access",
            )),
            _ => None,
        }
    }

    pub fn env_key_names(&self) -> &'static [&'static str] {
        match self {
            Self::BuiltInLocal | Self::Ollama => &[],
            Self::OpenAi => &["OPENAI_API_KEY", "CHATGPT_API_KEY"],
            Self::Gemini => &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
            Self::OpenRouter => &["OPENROUTER_API_KEY"],
            Self::Kimi => &["KIMI_API_KEY", "MOONSHOT_API_KEY"],
            Self::DeepSeek => &["DEEPSEEK_API_KEY"],
            Self::Zai => &["ZAI_API_KEY", "ZHIPU_API_KEY"],
            Self::Qwen => &["QWEN_API_KEY", "DASHSCOPE_API_KEY"],
            Self::CustomOpenAi => &["OPENAI_COMPAT_API_KEY"],
        }
    }

    pub fn has_credentials(&self) -> bool {
        if matches!(self, Self::BuiltInLocal | Self::Ollama | Self::CustomOpenAi) {
            return true;
        }
        crate::oauth::resolve_provider_auth(*self).is_some()
    }
}

/// User-defined OpenAI-compatible API endpoint (LM Studio, vLLM, Groq, Together,
/// Fireworks, LiteLLM, Azure OpenAI, local MLX, or any `/v1/chat/completions` server).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomOpenAiEndpoint {
    pub id: Uuid,
    pub name: String,
    pub base_url: String,
    pub default_model: String,
    /// Optional literal API key, `$ENV_VAR` / `env:ENV_VAR` reference, or empty for local servers.
    #[serde(default)]
    pub api_key: String,
}

impl CustomOpenAiEndpoint {
    pub fn new(
        name: impl Into<String>,
        base_url: impl Into<String>,
        default_model: impl Into<String>,
        api_key: impl Into<String>,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: name.into().trim().to_owned(),
            base_url: base_url.into().trim().trim_end_matches('/').to_owned(),
            default_model: default_model.into().trim().to_owned(),
            api_key: api_key.into().trim().to_owned(),
        }
    }

    /// Resolves the API key: returns `None` if empty (no auth header), resolves `$VAR` / `env:VAR`
    /// from environment or shell profile, or returns the literal key.
    pub fn resolve_api_key(&self) -> Option<String> {
        let raw = self.api_key.trim();
        if raw.is_empty() {
            return None;
        }
        if let Some(var) = raw.strip_prefix('$').or_else(|| raw.strip_prefix("env:")) {
            return crate::oauth::lookup_env_var(var.trim());
        }
        Some(raw.to_owned())
    }
}

/// Persistent JSON store (`~/Library/Application Support/Solar/custom_endpoints.json`, mode 0600)
/// for user-defined OpenAI-compatible endpoints.
#[derive(Debug, Clone)]
pub struct CustomEndpointStore {
    path: PathBuf,
    endpoints: Vec<CustomOpenAiEndpoint>,
}

impl CustomEndpointStore {
    pub fn default_path() -> PathBuf {
        active_profile_data_dir().join("custom_endpoints.json")
    }

    pub fn path_for_profile(profile_id: &str) -> PathBuf {
        profile_data_dir_for(profile_id).join("custom_endpoints.json")
    }

    pub fn load_default() -> Self {
        Self::load_from(Self::default_path())
    }

    pub fn load_for_profile(profile_id: &str) -> Self {
        Self::load_from(Self::path_for_profile(profile_id))
    }

    pub fn load_from(path: PathBuf) -> Self {
        let endpoints = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<CustomOpenAiEndpoint>>(&raw).ok())
            .unwrap_or_default();
        Self { path, endpoints }
    }

    pub fn endpoints(&self) -> &[CustomOpenAiEndpoint] {
        &self.endpoints
    }

    pub fn add(&mut self, endpoint: CustomOpenAiEndpoint) -> CustomOpenAiEndpoint {
        self.endpoints.push(endpoint.clone());
        self.persist();
        endpoint
    }

    pub fn remove(&mut self, id: Uuid) -> bool {
        let before = self.endpoints.len();
        self.endpoints.retain(|e| e.id != id);
        if self.endpoints.len() != before {
            self.persist();
            true
        } else {
            false
        }
    }

    fn persist(&self) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.endpoints) {
            let _ = std::fs::write(&self.path, json);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(
                    &self.path,
                    std::fs::Permissions::from_mode(0o600),
                );
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FreehandSandboxMode {
    LocalWorkspace,
    DockerContainer { image: String },
}

impl Default for FreehandSandboxMode {
    fn default() -> Self {
        Self::LocalWorkspace
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceMeter {
    pub elapsed_ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub context_window: u64,
    pub estimated_cost_usd: f64,
    pub steps: usize,
}

impl Default for ResourceMeter {
    fn default() -> Self {
        Self {
            elapsed_ms: 0,
            input_tokens: 0,
            output_tokens: 0,
            context_window: 200_000,
            estimated_cost_usd: 0.0,
            steps: 0,
        }
    }
}

impl ResourceMeter {
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens + self.output_tokens
    }

    pub fn record_usage(&mut self, input: u64, output: u64) {
        self.input_tokens += input;
        self.output_tokens += output;
        // Blended frontier reference pricing ($3 / 1M in, $15 / 1M out)
        self.estimated_cost_usd = (self.input_tokens as f64 * 0.000_003)
            + (self.output_tokens as f64 * 0.000_015);
    }

    /// Formats the Freehand status meter appended to tool outputs.
    pub fn format_meter_line(&self) -> String {
        let secs = self.elapsed_ms as f64 / 1000.0;
        format!(
            "[meter: elapsed={secs:.1}s | tokens={}/{} | cost=${:.4} | steps={}]",
            self.total_tokens(),
            self.context_window,
            self.estimated_cost_usd,
            self.steps
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MessageRole {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmMessage {
    pub role: MessageRole,
    pub content: String,
    pub tool_call_id: Option<String>,
    pub tool_calls: Vec<ToolCall>,
}

#[derive(Debug, Clone)]
pub struct LlmResponse {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRunConfig {
    pub session_id: Uuid,
    pub harness: HarnessKind,
    pub provider: ProviderKind,
    pub model: String,
    #[serde(default)]
    pub custom_endpoint: Option<CustomOpenAiEndpoint>,
    pub include_active_tab_context: bool,
    pub include_all_tabs: bool,
    pub max_steps: usize,
    pub freehand_sandbox: FreehandSandboxMode,
    #[serde(default)]
    pub speed_profile: AgentSpeedProfile,
    #[serde(default = "default_true")]
    pub use_feedback_optimization: bool,
}

impl Default for AgentRunConfig {
    fn default() -> Self {
        let provider = if ProviderKind::Gemini.has_credentials() {
            ProviderKind::Gemini
        } else if ProviderKind::OpenAi.has_credentials() {
            ProviderKind::OpenAi
        } else if ProviderKind::OpenRouter.has_credentials() {
            ProviderKind::OpenRouter
        } else {
            ProviderKind::BuiltInLocal
        };
        Self {
            session_id: Uuid::new_v4(),
            harness: HarnessKind::Freehand,
            provider,
            model: provider.default_model().to_owned(),
            custom_endpoint: None,
            include_active_tab_context: true,
            include_all_tabs: false,
            max_steps: 12,
            freehand_sandbox: FreehandSandboxMode::LocalWorkspace,
            speed_profile: AgentSpeedProfile::Fast,
            use_feedback_optimization: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AgentEvent {
    Status {
        message: String,
    },
    ToolInvoked {
        step: usize,
        name: String,
        input_preview: String,
    },
    ToolCompleted {
        step: usize,
        name: String,
        output_preview: String,
        ok: bool,
    },
    SwarmNodeUpdated {
        node_id: String,
        parent_id: Option<String>,
        role: String,
        tier: SwarmTier,
        status: SwarmNodeStatus,
        summary: String,
        elapsed_ms: u64,
    },
    MeterUpdated(ResourceMeter),
    AssistantDelta {
        text: String,
    },
    AssistantMessage {
        text: String,
        timestamp: DateTime<Utc>,
    },
    TranscriptPath(String),
    Finished {
        meter: ResourceMeter,
    },
    Error(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_cli_resolution_checks_executable_extensions() {
        assert_eq!(
            cli_candidate_names_for_windows("agy"),
            vec!["agy.exe", "agy.cmd", "agy.bat", "agy"]
        );
        assert_eq!(
            cli_candidate_names_for_windows("op.exe"),
            vec!["op.exe"]
        );
    }
}
