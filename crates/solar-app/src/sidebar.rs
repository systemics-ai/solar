use chrono::{DateTime, Utc};
use solar_agent::{
    AgentRunConfig, ExternalCliKind, FreehandSandboxMode, HarnessKind, ProviderKind, ResourceMeter,
};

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
    Assistant {
        text: String,
        timestamp: DateTime<Utc>,
    },
    Notice {
        text: String,
        is_error: bool,
    },
}

#[derive(Debug, Clone)]
pub struct AgentSidebarState {
    pub open: bool,
    pub settings_open: bool,
    pub running: bool,
    pub config: AgentRunConfig,
    pub meter: ResourceMeter,
    pub transcript_path: Option<String>,
    pub items: Vec<ThreadItem>,
}

impl Default for AgentSidebarState {
    fn default() -> Self {
        let config = AgentRunConfig::default();
        Self {
            open: true,
            settings_open: false,
            running: false,
            meter: ResourceMeter::default(),
            transcript_path: None,
            items: Vec::new(),
            config,
        }
    }
}

impl AgentSidebarState {
    pub fn all_harnesses() -> &'static [HarnessKind] {
        &[
            HarnessKind::Freehand,
            HarnessKind::BrowserAgent,
            HarnessKind::ExternalCli(ExternalCliKind::ClaudeCode),
            HarnessKind::ExternalCli(ExternalCliKind::Codex),
            HarnessKind::ExternalCli(ExternalCliKind::GeminiCli),
        ]
    }

    pub fn all_providers() -> &'static [ProviderKind] {
        &[
            ProviderKind::BuiltInLocal,
            ProviderKind::Anthropic,
            ProviderKind::OpenAi,
            ProviderKind::Gemini,
            ProviderKind::Ollama,
        ]
    }

    pub fn toggle_freehand_sandbox(&mut self) {
        self.config.freehand_sandbox = match &self.config.freehand_sandbox {
            FreehandSandboxMode::LocalWorkspace => FreehandSandboxMode::DockerContainer {
                image: "ubuntu:24.04".into(),
            },
            FreehandSandboxMode::DockerContainer { .. } => FreehandSandboxMode::LocalWorkspace,
        };
    }

    pub fn sandbox_label(&self) -> &'static str {
        match self.config.freehand_sandbox {
            FreehandSandboxMode::LocalWorkspace => "Local Workspace",
            FreehandSandboxMode::DockerContainer { .. } => "Docker Sandbox",
        }
    }
}
