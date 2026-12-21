use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExternalCliKind {
    ClaudeCode,
    Codex,
    GeminiCli,
}

impl ExternalCliKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex CLI",
            Self::GeminiCli => "Gemini CLI",
        }
    }

    pub fn binary(&self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::Codex => "codex",
            Self::GeminiCli => "gemini",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HarnessKind {
    /// Microsoft Research Freehand-inspired minimalist harness:
    /// single bash tool + editable transcript.jsonl + live resource meter + minimal prompt.
    Freehand,
    /// Structured tool-use browser agent driving tabs/DOM/input via typed CDP tools.
    BrowserAgent,
    /// Delegates to an installed external agent CLI with SOLAR_CDP_URL & tab context injected.
    ExternalCli(ExternalCliKind),
}

impl HarnessKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Freehand => "Freehand",
            Self::BrowserAgent => "Browser Agent",
            Self::ExternalCli(cli) => cli.label(),
        }
    }

    pub fn short_description(&self) -> &'static str {
        match self {
            Self::Freehand => "Minimalist bash + editable transcript.jsonl + live meter",
            Self::BrowserAgent => "Structured CDP browser automation (click, type, DOM, tabs)",
            Self::ExternalCli(_) => "External CLI harness with SOLAR_CDP_URL & page context",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderKind {
    BuiltInLocal,
    Anthropic,
    OpenAi,
    Gemini,
    Ollama,
}

impl ProviderKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::BuiltInLocal => "Built-in Local",
            Self::Anthropic => "Anthropic",
            Self::OpenAi => "OpenAI",
            Self::Gemini => "Gemini",
            Self::Ollama => "Ollama",
        }
    }

    pub fn default_model(&self) -> &'static str {
        match self {
            Self::BuiltInLocal => "solar-local-planner",
            Self::Anthropic => "claude-sonnet-4-20250514",
            Self::OpenAi => "gpt-4.1",
            Self::Gemini => "gemini-2.5-pro",
            Self::Ollama => "qwen3:14b",
        }
    }

    pub fn env_key_name(&self) -> Option<&'static str> {
        match self {
            Self::BuiltInLocal | Self::Ollama => None,
            Self::Anthropic => Some("ANTHROPIC_API_KEY"),
            Self::OpenAi => Some("OPENAI_API_KEY"),
            Self::Gemini => Some("GEMINI_API_KEY"),
        }
    }

    pub fn has_credentials(&self) -> bool {
        match self.env_key_name() {
            None => true,
            Some(var) => std::env::var(var)
                .map(|v| !v.trim().is_empty())
                .unwrap_or(false),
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRunConfig {
    pub session_id: Uuid,
    pub harness: HarnessKind,
    pub provider: ProviderKind,
    pub model: String,
    pub include_active_tab_context: bool,
    pub include_all_tabs: bool,
    pub max_steps: usize,
    pub freehand_sandbox: FreehandSandboxMode,
}

impl Default for AgentRunConfig {
    fn default() -> Self {
        let provider = if ProviderKind::Anthropic.has_credentials() {
            ProviderKind::Anthropic
        } else if ProviderKind::OpenAi.has_credentials() {
            ProviderKind::OpenAi
        } else if ProviderKind::Gemini.has_credentials() {
            ProviderKind::Gemini
        } else {
            ProviderKind::BuiltInLocal
        };
        Self {
            session_id: Uuid::new_v4(),
            harness: HarnessKind::Freehand,
            provider,
            model: provider.default_model().to_owned(),
            include_active_tab_context: true,
            include_all_tabs: false,
            max_steps: 12,
            freehand_sandbox: FreehandSandboxMode::LocalWorkspace,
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
    MeterUpdated(ResourceMeter),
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
