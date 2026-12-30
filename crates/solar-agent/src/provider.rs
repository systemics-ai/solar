use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Result, anyhow};
use async_trait::async_trait;
use serde_json::{Value, json};
use uuid::Uuid;

fn build_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(120))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

async fn read_json_response(resp: reqwest::Response, endpoint: &str) -> Result<(reqwest::StatusCode, Value)> {
    let status = resp.status();
    let raw = resp.text().await.map_err(|e| anyhow!("HTTP {status} from {endpoint} (body read failed: {e})"))?;
    let data = serde_json::from_str::<Value>(&raw).map_err(|e| {
        let preview: String = raw.trim().chars().take(400).collect();
        anyhow!("HTTP {status} from {endpoint}: non-JSON response ({e}): {preview}")
    })?;
    Ok((status, data))
}

use crate::oauth::resolve_provider_auth;
use crate::types::{
    AgentRunConfig, CustomOpenAiEndpoint, LlmMessage, LlmResponse, MessageRole, ProviderKind,
    ToolCall, ToolDefinition, enriched_shell_path, resolve_cli_binary,
};

#[async_trait]
pub trait ModelProvider: Send + Sync {
    async fn complete(
        &self,
        model: &str,
        system_prompt: &str,
        messages: &[LlmMessage],
        tools: &[ToolDefinition],
    ) -> Result<LlmResponse>;
}

pub fn create_provider(kind: ProviderKind) -> Box<dyn ModelProvider> {
    match kind {
        ProviderKind::OpenAi => Box::new(OpenAiCompatibleProvider::for_provider(ProviderKind::OpenAi)),
        ProviderKind::OpenRouter => Box::new(OpenAiCompatibleProvider::for_provider(ProviderKind::OpenRouter)),
        ProviderKind::Kimi => Box::new(OpenAiCompatibleProvider::for_provider(ProviderKind::Kimi)),
        ProviderKind::DeepSeek => Box::new(OpenAiCompatibleProvider::for_provider(ProviderKind::DeepSeek)),
        ProviderKind::Zai => Box::new(OpenAiCompatibleProvider::for_provider(ProviderKind::Zai)),
        ProviderKind::Qwen => Box::new(OpenAiCompatibleProvider::for_provider(ProviderKind::Qwen)),
        ProviderKind::Ollama => Box::new(OpenAiCompatibleProvider::for_provider(ProviderKind::Ollama)),
        ProviderKind::CustomOpenAi => Box::new(OpenAiCompatibleProvider::for_provider(ProviderKind::CustomOpenAi)),
        ProviderKind::Gemini => Box::new(GeminiProvider::new()),
        ProviderKind::BuiltInLocal => Box::new(BuiltInLocalProvider),
    }
}

pub fn create_provider_for_config(config: &AgentRunConfig) -> Box<dyn ModelProvider> {
    if config.provider == ProviderKind::CustomOpenAi
        && let Some(ep) = &config.custom_endpoint
    {
        return Box::new(OpenAiCompatibleProvider::for_custom_endpoint(ep.clone()));
    }
    create_provider(config.provider)
}

pub struct OpenAiCompatibleProvider {
    http: reqwest::Client,
    provider: ProviderKind,
    base_url: String,
    requires_auth: bool,
    custom_endpoint: Option<CustomOpenAiEndpoint>,
}

impl OpenAiCompatibleProvider {
    pub fn for_provider(provider: ProviderKind) -> Self {
        let base_url = match provider {
            ProviderKind::OpenAi => crate::oauth::lookup_env_var("OPENAI_BASE_URL")
                .unwrap_or_else(|| provider.base_url().to_owned()),
            ProviderKind::Ollama => crate::oauth::lookup_env_var("OLLAMA_BASE_URL")
                .unwrap_or_else(|| provider.base_url().to_owned()),
            ProviderKind::CustomOpenAi => crate::oauth::lookup_env_var("OPENAI_COMPAT_BASE_URL")
                .unwrap_or_else(|| provider.base_url().to_owned()),
            _ => provider.base_url().to_owned(),
        };
        Self {
            http: build_http_client(),
            provider,
            base_url,
            requires_auth: !matches!(provider, ProviderKind::Ollama | ProviderKind::CustomOpenAi),
            custom_endpoint: None,
        }
    }

    pub fn for_custom_endpoint(endpoint: CustomOpenAiEndpoint) -> Self {
        Self {
            http: build_http_client(),
            provider: ProviderKind::CustomOpenAi,
            base_url: endpoint.base_url.clone(),
            requires_auth: false,
            custom_endpoint: Some(endpoint),
        }
    }
}

#[async_trait]
impl ModelProvider for OpenAiCompatibleProvider {
    async fn complete(
        &self,
        model: &str,
        system_prompt: &str,
        messages: &[LlmMessage],
        tools: &[ToolDefinition],
    ) -> Result<LlmResponse> {
        let mut api_messages = vec![json!({ "role": "system", "content": system_prompt })];
        for m in messages {
            match m.role {
                MessageRole::System => {}
                MessageRole::User => api_messages.push(json!({ "role": "user", "content": m.content })),
                MessageRole::Assistant => {
                    if m.tool_calls.is_empty() {
                        api_messages.push(json!({ "role": "assistant", "content": m.content }));
                    } else {
                        let calls: Vec<Value> = m
                            .tool_calls
                            .iter()
                            .map(|tc| {
                                json!({
                                    "id": tc.id,
                                    "type": "function",
                                    "function": {
                                        "name": tc.name,
                                        "arguments": tc.arguments.to_string()
                                    }
                                })
                            })
                            .collect();
                        let content_val = if m.content.is_empty() {
                            Value::Null
                        } else {
                            Value::String(m.content.clone())
                        };
                        api_messages.push(json!({
                            "role": "assistant",
                            "content": content_val,
                            "tool_calls": calls
                        }));
                    }
                }
                MessageRole::Tool => {
                    api_messages.push(json!({
                        "role": "tool",
                        "tool_call_id": m.tool_call_id.clone().unwrap_or_default(),
                        "content": m.content
                    }));
                }
            }
        }

        let api_tools: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters
                    }
                })
            })
            .collect();

        let custom_key = self
            .custom_endpoint
            .as_ref()
            .and_then(CustomOpenAiEndpoint::resolve_api_key);
        let auth = if custom_key.is_some() {
            None
        } else if self.requires_auth {
            Some(resolve_provider_auth(self.provider).ok_or_else(|| {
                anyhow!(
                    "{} is not connected. Click Sign in / Key in Solar Agents → Providers or set {}.",
                    self.provider.label(),
                    self.provider.env_key_names().join(" / ")
                )
            })?)
        } else {
            resolve_provider_auth(self.provider)
        };

        let effective_base = auth
            .as_ref()
            .and_then(|a| a.api_base_url.as_deref())
            .unwrap_or(self.base_url.as_str());
        let effective_model = if model.trim().is_empty() {
            self.custom_endpoint
                .as_ref()
                .map(|e| e.default_model.as_str())
                .filter(|m| !m.is_empty())
                .or_else(|| auth.as_ref().and_then(|a| a.model_override.as_deref()))
                .unwrap_or_else(|| self.provider.default_model())
        } else {
            model
        };

        let mut body = json!({
            "model": effective_model,
            "messages": api_messages
        });
        if !api_tools.is_empty() {
            body["tools"] = Value::Array(api_tools);
        }

        let endpoint = format!("{}/chat/completions", effective_base.trim_end_matches('/'));
        let build_req = |payload: &Value| {
            let mut req = self.http.post(&endpoint).json(payload);
            if self.provider == ProviderKind::OpenRouter {
                req = req
                    .header("HTTP-Referer", "https://github.com/systemics-ai/solar")
                    .header("X-Title", "Solar Browser");
            }
            if let Some(k) = &custom_key {
                req = req.bearer_auth(k);
            } else if let Some(a) = &auth {
                if self.provider == ProviderKind::Kimi && a.auth_method == "oauth_device" {
                    req = req
                        .header("User-Agent", "KimiCLI/1.3.0")
                        .header("X-Msh-Platform", "kimi_cli")
                        .header("X-Msh-Version", "1.3.0");
                }
                if self.provider == ProviderKind::Qwen && a.auth_method == "oauth_device" {
                    req = req.header("User-Agent", "QwenCode/0.5.0 (Macintosh; arm64)");
                }
                req = req.bearer_auth(&a.token);
            }
            req
        };

        let resp = build_req(&body).send().await?;
        let (mut status, mut data) = read_json_response(resp, &endpoint).await?;
        // Some local/smaller OpenAI-compatible endpoints reject `tools`; retry cleanly without tools.
        if !status.is_success() && body.get("tools").is_some() && status.as_u16() == 400 {
            let err_str = data.to_string().to_lowercase();
            if err_str.contains("tool") || err_str.contains("function") {
                body.as_object_mut().map(|m| m.remove("tools"));
                let retry_resp = build_req(&body).send().await?;
                (status, data) = read_json_response(retry_resp, &endpoint).await?;
            }
        }
        if !status.is_success() {
            return Err(anyhow!("OpenAI-compatible API error ({status}): {data}"));
        }

        let choice = data
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|c| c.first())
            .and_then(|c| c.get("message"))
            .ok_or_else(|| anyhow!("Missing message in API response"))?;

        let text = choice
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();

        let mut tool_calls = Vec::new();
        if let Some(calls) = choice.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let id = call
                    .get("id")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                let name = call
                    .get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let args_str = call
                    .get("function")
                    .and_then(|f| f.get("arguments"))
                    .and_then(Value::as_str)
                    .unwrap_or("{}");
                let arguments = serde_json::from_str(args_str).unwrap_or(json!({}));
                tool_calls.push(ToolCall {
                    id,
                    name,
                    arguments,
                    thought_signature: None,
                });
            }
        }

        let input_tokens = data
            .get("usage")
            .and_then(|u| u.get("prompt_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let output_tokens = data
            .get("usage")
            .and_then(|u| u.get("completion_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);

        Ok(LlmResponse {
            text,
            tool_calls,
            input_tokens,
            output_tokens,
        })
    }
}

pub struct GeminiProvider {
    http: reqwest::Client,
}

impl GeminiProvider {
    pub fn new() -> Self {
        Self {
            http: build_http_client(),
        }
    }
}

#[async_trait]
impl ModelProvider for GeminiProvider {
    async fn complete(
        &self,
        model: &str,
        system_prompt: &str,
        messages: &[LlmMessage],
        tools: &[ToolDefinition],
    ) -> Result<LlmResponse> {
        let auth = resolve_provider_auth(ProviderKind::Gemini)
            .ok_or_else(|| anyhow!("Gemini is not connected. Click OAuth in Solar Agents → Providers or set GEMINI_API_KEY."))?;

        // When signed in via Antigravity OAuth, execute cleanly via `agy -p`
        if auth.auth_method == "oauth_antigravity" || auth.token == "oauth:antigravity" {
            return complete_via_oauth_cli("agy", model, system_prompt, messages).await;
        }
        let api_key = auth.token;
        let effective_model = normalize_gemini_rest_model(model, auth.model_override.as_deref());

        let contents = build_gemini_contents(messages);

        let decls: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters
                })
            })
            .collect();

        let mut body = json!({
            "systemInstruction": { "parts": [{ "text": system_prompt }] },
            "contents": contents
        });
        if !decls.is_empty() {
            body["tools"] = json!([{ "functionDeclarations": decls }]);
        }

        let endpoint = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{effective_model}:generateContent?key={api_key}"
        );
        let resp = self.http.post(&endpoint).json(&body).send().await?;
        let (status, data) = read_json_response(resp, "generativelanguage.googleapis.com").await?;
        if !status.is_success() {
            return Err(anyhow!("Gemini API error ({status}): {data}"));
        }

        let mut text_parts = Vec::new();
        let mut tool_calls = Vec::new();
        if let Some(parts) = data
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|c| c.first())
            .and_then(|c| c.get("content"))
            .and_then(|c| c.get("parts"))
            .and_then(Value::as_array)
        {
            for part in parts {
                let is_thought = part
                    .get("thought")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if let Some(t) = part.get("text").and_then(Value::as_str)
                    && !(is_thought && part.get("functionCall").is_none())
                {
                    text_parts.push(t.to_owned());
                }
                if let Some(fc) = part.get("functionCall") {
                    tool_calls.push(ToolCall {
                        id: Uuid::new_v4().to_string(),
                        name: fc
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        arguments: fc.get("args").cloned().unwrap_or(json!({})),
                        thought_signature: part
                            .get("thoughtSignature")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                    });
                }
            }
        }

        if text_parts.is_empty() && tool_calls.is_empty() {
            if let Some(block_reason) = data
                .pointer("/promptFeedback/blockReason")
                .and_then(Value::as_str)
            {
                return Err(anyhow!("Gemini prompt blocked: {block_reason}"));
            }
            if let Some(finish_reason) = data
                .pointer("/candidates/0/finishReason")
                .and_then(Value::as_str)
            {
                return Err(anyhow!(
                    "Gemini returned an empty response (finishReason={finish_reason})"
                ));
            }
            return Err(anyhow!("Gemini returned an empty response"));
        }

        let input_tokens = data
            .get("usageMetadata")
            .and_then(|u| u.get("promptTokenCount"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let output_tokens = data
            .get("usageMetadata")
            .and_then(|u| u.get("candidatesTokenCount"))
            .and_then(Value::as_u64)
            .unwrap_or(0);

        Ok(LlmResponse {
            text: text_parts.join("\n"),
            tool_calls,
            input_tokens,
            output_tokens,
        })
    }
}

/// Zero-dependency local planner so Solar's Freehand and Browser Agent harnesses
/// work out of the box even before an external API key is configured.
pub struct BuiltInLocalProvider;

#[async_trait]
impl ModelProvider for BuiltInLocalProvider {
    async fn complete(
        &self,
        _model: &str,
        _system_prompt: &str,
        messages: &[LlmMessage],
        tools: &[ToolDefinition],
    ) -> Result<LlmResponse> {
        let has_bash = tools.iter().any(|t| t.name == "bash");
        let has_browser_tools = tools.iter().any(|t| t.name == "extract_page");

        // If a tool result was just observed, synthesize the final answer cleanly.
        if let Some(last) = messages.last()
            && matches!(last.role, MessageRole::Tool)
        {
            let excerpt: String = last.content.chars().take(1800).collect();
            return Ok(LlmResponse {
                text: format!(
                    "Completed inspection via local planner.\n\nObserved output:\n{excerpt}\n\nTip: Export GEMINI_API_KEY, OPENAI_API_KEY, OPENROUTER_API_KEY, or switch to Ollama for full frontier LLM reasoning."
                ),
                tool_calls: vec![],
                input_tokens: (last.content.len() / 4) as u64 + 120,
                output_tokens: 96,
            });
        }

        let user_prompt = messages
            .iter()
            .rev()
            .find(|m| matches!(m.role, MessageRole::User))
            .map(|m| m.content.as_str())
            .unwrap_or("");

        // Freehand harness local demonstration: inspect browser_context.json and transcript.jsonl via single bash tool
        if has_bash {
            let cmd = if cfg!(target_os = "windows") {
                if user_prompt.to_lowercase().contains("link") {
                    "if (Test-Path 'browser_context.json') { $d = Get-Content -Raw 'browser_context.json' | ConvertFrom-Json; Write-Output ('URL: ' + $d.url); $links = @($d.links); Write-Output ('Links: ' + $links.Count); $links | Select-Object -First 10 | ForEach-Object { Write-Output ('- ' + $_.text + ' ' + $_.href) } } else { Write-Output 'No browser_context.json' }"
                } else {
                    "Get-ChildItem | Select-Object Mode, Length, Name; if (Test-Path 'browser_context.json') { Write-Output '--- browser_context.json ---'; Get-Content -Raw 'browser_context.json' }; if (Test-Path 'transcript.jsonl') { Write-Output '--- transcript lines ---'; @(Get-Content 'transcript.jsonl').Count }"
                }
            } else if user_prompt.to_lowercase().contains("link") {
                "python3 -c \"import json; d=json.load(open('browser_context.json')); print('URL:', d.get('url')); print('Links:', len(d.get('links',[]))); [print('-', l['text'][:50], l['href']) for l in d.get('links',[])[:10]]\""
            } else {
                "ls -la && echo '--- browser_context.json ---' && head -c 900 browser_context.json && echo '' && echo '--- transcript lines ---' && wc -l transcript.jsonl"
            };
            return Ok(LlmResponse {
                text: "Running Freehand shell inspection on the session workspace and active browser context.".into(),
                tool_calls: vec![ToolCall {
                    id: format!("local_{}", Uuid::new_v4().simple()),
                    name: "bash".into(),
                    arguments: json!({ "command": cmd }),
                    thought_signature: None,
                }],
                input_tokens: (user_prompt.len() / 4) as u64 + 180,
                output_tokens: 64,
            });
        }

        // Structured browser harness local demonstration
        if has_browser_tools {
            if let Some(url) = extract_first_url(user_prompt) {
                return Ok(LlmResponse {
                    text: format!("Navigating active tab to {url}."),
                    tool_calls: vec![ToolCall {
                        id: format!("local_{}", Uuid::new_v4().simple()),
                        name: "navigate".into(),
                        arguments: json!({ "url": url }),
                        thought_signature: None,
                    }],
                    input_tokens: 150,
                    output_tokens: 45,
                });
            }
            return Ok(LlmResponse {
                text: "Extracting live DOM and accessibility snapshot from the active tab.".into(),
                tool_calls: vec![ToolCall {
                    id: format!("local_{}", Uuid::new_v4().simple()),
                    name: "extract_page".into(),
                    arguments: json!({}),
                    thought_signature: None,
                }],
                input_tokens: 150,
                output_tokens: 45,
            });
        }

        Ok(LlmResponse {
            text: format!("Received prompt: \"{user_prompt}\". Configure an API key or Ollama to run full multi-step reasoning."),
            tool_calls: vec![],
            input_tokens: 80,
            output_tokens: 40,
        })
    }
}

fn extract_first_url(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|tok| tok.starts_with("http://") || tok.starts_with("https://"))
        .map(|s| s.trim_matches(|c: char| matches!(c, ',' | '.' | ')' | '"')).to_owned())
}

pub(crate) fn normalize_gemini_rest_model<'a>(
    model: &'a str,
    auth_override: Option<&'a str>,
) -> &'a str {
    let trimmed = model.trim();
    if trimmed.is_empty()
        || trimmed == "solar-local-planner"
        || trimmed.starts_with("gemini-4-")
        || trimmed.contains("orchestrator")
    {
        auth_override
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| ProviderKind::Gemini.default_model())
    } else {
        trimmed
    }
}

pub(crate) fn build_gemini_contents(messages: &[LlmMessage]) -> Vec<Value> {
    let mut call_names: HashMap<String, String> = HashMap::new();
    let mut contents: Vec<Value> = Vec::new();
    for m in messages {
        match m.role {
            MessageRole::System => {}
            MessageRole::User => {
                contents.push(json!({
                    "role": "user",
                    "parts": [{ "text": m.content }]
                }));
            }
            MessageRole::Assistant => {
                let mut parts: Vec<Value> = Vec::new();
                if !m.content.is_empty() || m.tool_calls.is_empty() {
                    parts.push(json!({ "text": m.content }));
                }
                for tc in &m.tool_calls {
                    call_names.insert(tc.id.clone(), tc.name.clone());
                    let mut p = json!({
                        "functionCall": {
                            "name": tc.name,
                            "args": tc.arguments
                        }
                    });
                    if let Some(ref sig) = tc.thought_signature {
                        p["thoughtSignature"] = json!(sig);
                    }
                    parts.push(p);
                }
                contents.push(json!({
                    "role": "model",
                    "parts": parts
                }));
            }
            MessageRole::Tool => {
                let fn_name = m
                    .tool_call_id
                    .as_deref()
                    .and_then(|id| call_names.get(id))
                    .map(String::as_str)
                    .unwrap_or("bash");
                let fr_part = json!({
                    "functionResponse": {
                        "name": fn_name,
                        "response": { "output": m.content }
                    }
                });
                let can_merge = contents.last().is_some_and(|last| {
                    last.get("role").and_then(Value::as_str) == Some("user")
                        && last
                            .get("parts")
                            .and_then(Value::as_array)
                            .is_some_and(|parts| {
                                !parts.is_empty()
                                    && parts.iter().all(|p| p.get("functionResponse").is_some())
                            })
                });
                if can_merge
                    && let Some(parts) = contents
                        .last_mut()
                        .and_then(|last| last.get_mut("parts"))
                        .and_then(Value::as_array_mut)
                {
                    parts.push(fr_part);
                } else {
                    contents.push(json!({
                        "role": "user",
                        "parts": [fr_part]
                    }));
                }
            }
        }
    }
    contents
}

/// Runs a single chat turn via an authenticated local OAuth CLI (`agy`)
/// so users signed in with Gemini/Antigravity OAuth can chat natively in Solar.
async fn complete_via_oauth_cli(
    cli_name: &str,
    model: &str,
    system_prompt: &str,
    messages: &[LlmMessage],
) -> Result<LlmResponse> {
    let bin = resolve_cli_binary(cli_name)
        .ok_or_else(|| anyhow!("`{cli_name}` CLI binary not found on PATH"))?;

    let mut prompt = String::new();
    if !system_prompt.trim().is_empty() {
        prompt.push_str("System context:\n");
        prompt.push_str(system_prompt.trim());
        prompt.push_str("\n\n");
    }
    for m in messages {
        match m.role {
            MessageRole::User => {
                prompt.push_str("User: ");
                prompt.push_str(&m.content);
                prompt.push('\n');
            }
            MessageRole::Assistant => {
                prompt.push_str("Assistant: ");
                prompt.push_str(&m.content);
                prompt.push('\n');
            }
            MessageRole::Tool => {
                prompt.push_str("Tool output: ");
                prompt.push_str(&m.content);
                prompt.push('\n');
            }
            MessageRole::System => {}
        }
    }

    let mut cmd = tokio::process::Command::new(&bin);
    cmd.args(["-p", &prompt, "--output-format", "text"]);
    if cli_name == "agy" {
        cmd.args(["--dangerously-skip-permissions", "--disable-slash-commands"]);
        cmd.args(crate::harness::external_cli::build_agy_model_args(
            model,
            crate::types::AgentSpeedProfile::Fast,
        ));
    }
    cmd.env("PATH", enriched_shell_path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);

    let child = cmd
        .spawn()
        .map_err(|e| anyhow!("Failed to invoke `{cli_name}`: {e}"))?;
    let pid = child.id();

    let out = match tokio::time::timeout(
        std::time::Duration::from_secs(90),
        child.wait_with_output(),
    )
    .await
    {
        Ok(res) => res.map_err(|e| anyhow!("Failed to invoke `{cli_name}`: {e}"))?,
        Err(_) => {
            crate::harness::external_cli::kill_child_group(pid);
            return Err(anyhow!("`{cli_name}` OAuth chat timed out after 90s"));
        }
    };

    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    if !out.status.success() && stdout.is_empty() {
        return Err(anyhow!(
            "`{cli_name}` exited with {:?}: {stderr}",
            out.status.code()
        ));
    }

    let text = if stdout.is_empty() { stderr } else { stdout };
    let est_in = (prompt.len() / 4) as u64;
    let est_out = (text.len() / 4) as u64;
    Ok(LlmResponse {
        text,
        tool_calls: vec![],
        input_tokens: est_in,
        output_tokens: est_out,
    })
}
