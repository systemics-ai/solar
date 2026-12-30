use std::collections::HashMap;

use chrono::{DateTime, Utc};
use solar_agent::{
    AgentRunConfig, CustomAgentStore, CustomCliAgent, CustomEndpointStore, CustomOpenAiEndpoint,
    DiscoveredModel, ExternalCliKind, FeedbackRating, FeedbackStore, FreehandSandboxMode,
    HarnessKind, ModelDiscoveryTarget, ModelSelection, ProviderAuthStore, ProviderKind,
    ResourceMeter, SwarmConfig, SwarmNodeStatus, SwarmProfileKind, SwarmProfileStore, SwarmTier,
};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub enum ModelCatalogState {
    Idle,
    Loading,
    Ready(Vec<DiscoveredModel>),
    Error(String),
}

#[derive(Debug, Clone)]
pub struct SwarmNodeState {
    pub node_id: String,
    #[allow(dead_code)]
    pub parent_id: Option<String>,
    pub role: String,
    pub tier: SwarmTier,
    pub status: SwarmNodeStatus,
    pub summary: String,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone)]
pub enum ThreadItem {
    User {
        text: String,
        timestamp: DateTime<Utc>,
    },
    Tool {
        step: usize,
        name: String,
        input_preview: String,
        output_preview: Option<String>,
        ok: Option<bool>,
    },
    SwarmBoard {
        profile_name: String,
        hierarchy_label: String,
        nodes: Vec<SwarmNodeState>,
    },
    Assistant {
        text: String,
        timestamp: DateTime<Utc>,
        prompt: String,
        rating: Option<FeedbackRating>,
        feedback_reason: Option<String>,
        feedback_tags_open: bool,
        tool_trace: Vec<String>,
        elapsed_ms: u64,
    },
    Notice {
        text: String,
        is_error: bool,
    },
}

#[derive(Debug, Clone)]
pub struct DetectedCli {
    pub kind: ExternalCliKind,
    pub binary_path: Option<String>,
}

impl DetectedCli {
    pub fn is_installed(&self) -> bool {
        self.binary_path.is_some()
    }

    pub fn display_path(&self) -> String {
        match &self.binary_path {
            Some(path) => shorten_home(path),
            None => "Not installed".into(),
        }
    }
}

pub fn shorten_home(path: &str) -> String {
    if let Some(home) = dirs::home_dir() {
        let h = home.to_string_lossy();
        if let Some(rest) = path.strip_prefix(h.as_ref()) {
            return format!("~{rest}");
        }
    }
    path.to_owned()
}

#[derive(Debug, Clone)]
pub struct AgentThread {
    #[allow(dead_code)]
    pub id: Uuid,
    pub title: String,
    pub config: AgentRunConfig,
    pub meter: ResourceMeter,
    pub transcript_path: Option<String>,
    pub items: Vec<ThreadItem>,
}

impl AgentThread {
    pub fn new(harness: HarnessKind, provider: ProviderKind, index: usize) -> Self {
        let mut config = AgentRunConfig::default();
        let label = harness.label();
        config.harness = harness;
        config.provider = provider;
        config.model = provider.default_model().to_owned();
        let title = if index <= 1 {
            label
        } else {
            format!("{label} {index}")
        };
        Self {
            id: config.session_id,
            title,
            config,
            meter: ResourceMeter::default(),
            transcript_path: None,
            items: Vec::new(),
        }
    }
}

pub struct AgentSidebarState {
    pub open: bool,
    pub settings_open: bool,
    pub launcher_open: bool,
    pub providers_open: bool,
    pub swarm_open: bool,
    pub custom_form_open: bool,
    pub custom_endpoint_form_open: bool,
    pub editing_token_provider: Option<ProviderKind>,
    pub oauth_status: Option<String>,
    pub oauth_pending_url: Option<String>,
    pub model_catalogs: HashMap<String, ModelCatalogState>,
    pub model_dropdown_open: bool,
    pub running: bool,
    pub threads: Vec<AgentThread>,
    pub active_thread: usize,
    pub detected_clis: Vec<DetectedCli>,
    pub custom_store: CustomAgentStore,
    pub custom_endpoints: CustomEndpointStore,
    pub auth_store: ProviderAuthStore,
    pub swarm_draft: SwarmConfig,
    pub swarm_store: SwarmProfileStore,
    pub feedback_store: FeedbackStore,
    pub active_run_prompt: String,
    pub active_run_tools: Vec<String>,
    next_thread_num: usize,
}

impl Default for AgentSidebarState {
    fn default() -> Self {
        Self::load_for_profile(&solar_agent::active_profile_id(), None)
    }
}

impl AgentSidebarState {
    pub fn load_for_profile(
        profile_id: &str,
        settings: Option<&crate::controllers::ProfileSettings>,
    ) -> Self {
        let detected_clis = Self::scan_installed_clis();
        let custom_store = CustomAgentStore::load_for_profile(profile_id);
        let custom_endpoints = CustomEndpointStore::load_for_profile(profile_id);
        let auth_store = ProviderAuthStore::load_for_profile(profile_id);
        let swarm_store = SwarmProfileStore::load_for_profile(profile_id);
        let feedback_store = FeedbackStore::load_for_profile(profile_id);
        let mut default_cfg = AgentRunConfig::default();

        // Pick provider from profile settings first, then this profile's connected auth store.
        let resolved_provider = settings
            .and_then(|s| s.default_provider)
            .or_else(|| {
                if auth_store.is_connected(ProviderKind::Gemini)
                    || ProviderKind::Gemini.has_credentials()
                {
                    Some(ProviderKind::Gemini)
                } else if auth_store.is_connected(ProviderKind::OpenAi)
                    || ProviderKind::OpenAi.has_credentials()
                {
                    Some(ProviderKind::OpenAi)
                } else if auth_store.is_connected(ProviderKind::OpenRouter)
                    || ProviderKind::OpenRouter.has_credentials()
                {
                    Some(ProviderKind::OpenRouter)
                } else {
                    auth_store.connected_providers().into_iter().next()
                }
            })
            .unwrap_or(ProviderKind::BuiltInLocal);
        default_cfg.provider = resolved_provider;
        default_cfg.model = settings
            .and_then(|s| s.default_model.clone())
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| resolved_provider.default_model().to_owned());

        let initial_harness = settings
            .and_then(|s| s.default_harness_slug.as_deref())
            .and_then(|slug| crate::controllers::decode_harness_slug(slug, &custom_store))
            .unwrap_or_else(|| {
                if default_cfg.provider == ProviderKind::BuiltInLocal
                    || (default_cfg.provider == ProviderKind::Gemini
                        && auth_store.get(ProviderKind::Gemini).is_some_and(|r| {
                            r.auth_method == "oauth_antigravity"
                                || r.access_token == "oauth:antigravity"
                        })
                        && ExternalCliKind::Antigravity.is_installed())
                {
                    detected_clis
                        .iter()
                        .find(|c| c.is_installed())
                        .map(|c| HarnessKind::ExternalCli(c.kind))
                        .unwrap_or(HarnessKind::Freehand)
                } else {
                    HarnessKind::Freehand
                }
            });

        let swarm_draft =
            SwarmConfig::for_profile(SwarmProfileKind::ProductComparison, initial_harness.clone());
        let mut first = AgentThread::new(initial_harness, default_cfg.provider, 1);
        first.config.model = default_cfg.model;
        if let Some(s) = settings {
            first.config.speed_profile = s.default_speed_profile;
            first.config.include_active_tab_context = s.include_active_tab_context;
            first.config.use_feedback_optimization = s.use_feedback_optimization;
        }
        Self {
            open: settings.map(|s| s.sidebar_open).unwrap_or(true),
            settings_open: false,
            launcher_open: false,
            providers_open: false,
            swarm_open: false,
            custom_form_open: false,
            custom_endpoint_form_open: false,
            editing_token_provider: None,
            oauth_status: None,
            oauth_pending_url: None,
            model_catalogs: HashMap::new(),
            model_dropdown_open: false,
            running: false,
            threads: vec![first],
            active_thread: 0,
            detected_clis,
            custom_store,
            custom_endpoints,
            auth_store,
            swarm_draft,
            swarm_store,
            feedback_store,
            active_run_prompt: String::new(),
            active_run_tools: Vec::new(),
            next_thread_num: 2,
        }
    }

    pub fn connected_provider_names(&self) -> Vec<&'static str> {
        self.auth_store
            .connected_providers()
            .into_iter()
            .map(|p| p.label())
            .collect()
    }

    pub fn scan_installed_clis() -> Vec<DetectedCli> {
        ExternalCliKind::all()
            .iter()
            .map(|&kind| DetectedCli {
                kind,
                binary_path: kind.resolve_binary().map(|p| p.display().to_string()),
            })
            .collect()
    }

    pub fn refresh_detected_clis(&mut self) {
        self.detected_clis = Self::scan_installed_clis();
    }

    pub fn active(&self) -> &AgentThread {
        &self.threads[self.active_thread.min(self.threads.len().saturating_sub(1))]
    }

    pub fn active_mut(&mut self) -> &mut AgentThread {
        let idx = self.active_thread.min(self.threads.len().saturating_sub(1));
        &mut self.threads[idx]
    }

    pub fn active_discovery_target(&self) -> ModelDiscoveryTarget {
        let cfg = &self.active().config;
        match &cfg.harness {
            HarnessKind::ExternalCli(cli) => ModelDiscoveryTarget::ExternalCli(*cli),
            _ if cfg.provider == ProviderKind::CustomOpenAi => {
                if let Some(ep) = &cfg.custom_endpoint {
                    ModelDiscoveryTarget::CustomEndpoint {
                        id: ep.id,
                        name: ep.name.clone(),
                        base_url: ep.base_url.clone(),
                        api_key: ep.api_key.clone(),
                    }
                } else {
                    ModelDiscoveryTarget::Provider(ProviderKind::CustomOpenAi)
                }
            }
            _ => ModelDiscoveryTarget::Provider(cfg.provider),
        }
    }

    pub fn active_model_catalog(&self) -> &ModelCatalogState {
        let key = self.active_discovery_target().cache_key();
        self.model_catalogs
            .get(&key)
            .unwrap_or(&ModelCatalogState::Idle)
    }

    pub fn active_discovered_models(&self) -> Vec<DiscoveredModel> {
        match self.active_model_catalog() {
            ModelCatalogState::Ready(models) => models.clone(),
            _ => Vec::new(),
        }
    }

    pub fn active_model_selection(&self) -> ModelSelection {
        let target = self.active_discovery_target();
        let key = target.cache_key();
        let active_id = self.active().config.model.trim();
        let models = self.active_discovered_models();
        if let Some(found) = models.into_iter().find(|m| m.id == active_id) {
            ModelSelection::Discovered {
                provider_key: key,
                model: found,
            }
        } else {
            ModelSelection::Unselected
        }
    }

    pub fn select_discovered_model(&mut self, model: &DiscoveredModel) {
        self.active_mut().config.model = model.id.clone();
        self.model_dropdown_open = false;
    }

    pub fn reconcile_model_for_target(&mut self, cache_key: &str, models: &[DiscoveredModel]) {
        if models.is_empty() {
            return;
        }
        if self.active_discovery_target().cache_key() != cache_key {
            return;
        }
        let current = self.active().config.model.trim();
        if !models.iter().any(|m| m.id == current) {
            if cache_key == "cli:agy" {
                let preferred = self.active().config.speed_profile.agy_model();
                if let Some(found) = models.iter().find(|m| m.id == preferred) {
                    self.active_mut().config.model = found.id.clone();
                    return;
                }
            }
            self.active_mut().config.model = models[0].id.clone();
        }
    }

    pub fn spawn_thread(&mut self, harness: HarnessKind) -> usize {
        let provider = self.active().config.provider;
        let num = self.next_thread_num;
        self.next_thread_num += 1;
        let ready_note = match &harness {
            HarnessKind::ExternalCli(cli) => {
                let path = self
                    .detected_clis
                    .iter()
                    .find(|d| d.kind == *cli)
                    .map(|d| d.display_path())
                    .unwrap_or_else(|| cli.binary().into());
                format!(
                    "{} session ready ({path}). Active tab context & SOLAR_CDP_URL attached automatically.",
                    cli.label()
                )
            }
            HarnessKind::CustomCli(custom) => {
                let resolved = custom
                    .resolve_binary()
                    .map(|p| shorten_home(&p.display().to_string()))
                    .unwrap_or_else(|| format!("{} (not found on PATH)", custom.binary));
                format!(
                    "{} ready ({resolved} {}).",
                    custom.name, custom.args_template
                )
            }
            HarnessKind::Freehand => format!(
                "Freehand session ready ({} · {}). Runs bash with live browser_context.json.",
                provider.label(),
                provider.default_model()
            ),
            HarnessKind::BrowserAgent => format!(
                "Browser Agent session ready ({} · {}). Drives live Chromium tabs over CDP.",
                provider.label(),
                provider.default_model()
            ),
            HarnessKind::Swarm(cfg) => format!(
                "Swarm ready: {} ({} · {} workers, Coordinator: {}, Workers: {}).",
                cfg.name,
                cfg.hierarchy.label(),
                cfg.enabled_workers().len(),
                cfg.coordinator_harness.label(),
                cfg.worker_harness.label(),
            ),
        };
        let mut thread = AgentThread::new(harness, provider, num);
        thread.items.push(ThreadItem::Notice {
            text: ready_note,
            is_error: false,
        });
        self.threads.push(thread);
        self.active_thread = self.threads.len() - 1;
        self.launcher_open = false;
        self.providers_open = false;
        self.swarm_open = false;
        self.custom_form_open = false;
        self.settings_open = false;
        self.active_thread
    }

    pub fn refresh_auth_store(&mut self) {
        self.auth_store = ProviderAuthStore::load_default();
    }

    pub fn refresh_auth_store_for_profile(&mut self, profile_id: &str) {
        self.auth_store = ProviderAuthStore::load_for_profile(profile_id);
    }

    pub fn save_provider_token(&mut self, provider: ProviderKind, token: String) -> bool {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.auth_store
            .save_token(provider, trimmed.to_owned(), "api_key", None);
        true
    }

    pub fn disconnect_provider(&mut self, provider: ProviderKind) {
        self.auth_store.remove(provider);
    }

    pub fn is_provider_connected(&self, provider: ProviderKind) -> bool {
        self.auth_store.is_connected(provider) || provider.has_credentials()
    }

    pub fn has_stored_token(&self, provider: ProviderKind) -> bool {
        self.auth_store.is_connected(provider)
    }

    pub fn add_and_spawn_custom_agent(
        &mut self,
        name: String,
        binary: String,
        args_template: String,
    ) -> Option<usize> {
        let bin = binary.trim().to_owned();
        if bin.is_empty() {
            return None;
        }
        let label = if name.trim().is_empty() {
            bin.clone()
        } else {
            name.trim().to_owned()
        };
        let args = if args_template.trim().is_empty() {
            "{prompt}".to_owned()
        } else {
            args_template.trim().to_owned()
        };
        let saved = self.custom_store.add(CustomCliAgent::new(label, bin, args));
        Some(self.spawn_thread(HarnessKind::CustomCli(saved)))
    }

    pub fn remove_custom_agent(&mut self, id: Uuid) {
        self.custom_store.remove(id);
    }

    pub fn add_custom_endpoint(
        &mut self,
        name: String,
        base_url: String,
        default_model: String,
        api_key: String,
    ) -> Option<CustomOpenAiEndpoint> {
        let url = base_url.trim().trim_end_matches('/').to_owned();
        if url.is_empty() {
            return None;
        }
        let label = if name.trim().is_empty() {
            url.clone()
        } else {
            name.trim().to_owned()
        };
        let model = if default_model.trim().is_empty() {
            "gpt-4.1".to_owned()
        } else {
            default_model.trim().to_owned()
        };
        let saved = self
            .custom_endpoints
            .add(CustomOpenAiEndpoint::new(label, url, model, api_key));
        self.custom_endpoint_form_open = false;
        Some(saved)
    }

    pub fn remove_custom_endpoint(&mut self, id: Uuid) {
        self.custom_endpoints.remove(id);
    }

    pub fn switch_thread(&mut self, idx: usize) {
        if idx < self.threads.len() {
            self.active_thread = idx;
        }
    }

    pub fn close_thread(&mut self, idx: usize) {
        if self.threads.len() <= 1 || idx >= self.threads.len() {
            return;
        }
        self.threads.remove(idx);
        if self.active_thread >= self.threads.len() {
            self.active_thread = self.threads.len() - 1;
        }
    }

    pub fn all_harnesses(&self) -> Vec<HarnessKind> {
        let mut list = vec![
            HarnessKind::ExternalCli(ExternalCliKind::Antigravity),
            HarnessKind::ExternalCli(ExternalCliKind::Codex),
            HarnessKind::ExternalCli(ExternalCliKind::GeminiCli),
            HarnessKind::Freehand,
            HarnessKind::BrowserAgent,
        ];
        for custom in self.custom_store.agents() {
            list.push(HarnessKind::CustomCli(custom.clone()));
        }
        list
    }

    pub fn all_providers() -> &'static [ProviderKind] {
        ProviderKind::all()
    }

    pub fn toggle_freehand_sandbox(&mut self) {
        let mode = &mut self.active_mut().config.freehand_sandbox;
        *mode = match mode {
            FreehandSandboxMode::LocalWorkspace => FreehandSandboxMode::DockerContainer {
                image: "ubuntu:24.04".into(),
            },
            FreehandSandboxMode::DockerContainer { .. } => FreehandSandboxMode::LocalWorkspace,
        };
    }

    pub fn sandbox_label(&self) -> &'static str {
        match self.active().config.freehand_sandbox {
            FreehandSandboxMode::LocalWorkspace => "Local Workspace",
            FreehandSandboxMode::DockerContainer { .. } => "Docker Sandbox",
        }
    }
}
