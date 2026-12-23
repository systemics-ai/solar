use std::fs::{OpenOptions, create_dir_all};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Result, anyhow};
use chrono::Utc;
use serde_json::json;
use solar_engine::BrowserEngine;
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

use crate::feedback::FeedbackStore;
use crate::provider::create_provider_for_config;
use crate::types::{
    AgentEvent, AgentRunConfig, FreehandSandboxMode, LlmMessage, MessageRole, ResourceMeter,
    ToolDefinition, resolve_solar_mcp_binary,
};

/// Minimalist ~170-word Freehand system prompt inspired by Microsoft Research's Freehand harness.
/// Gives the model full autonomy over planning, bash execution, and editable transcript memory.
pub const FREEHAND_SYSTEM_PROMPT: &str = r#"You are running inside Solar's Freehand agent harness.
You have exactly one tool: `bash`, which runs shell commands in your session workspace.

Workspace files available right now:
- `transcript.jsonl`: your live conversation & step transcript. You may read, inspect, summarize, or compact it between steps if context grows large.
- `browser_context.json`: structured snapshot of the user's active Solar browser tab (URL, title, visible text, links, interactive coordinates, and accessibility summary).
- Environment variables: `SOLAR_CDP_URL` (live Chromium DevTools WebSocket), `SOLAR_ACTIVE_URL`, `SOLAR_SESSION_DIR`.

Every tool result ends with a `[meter: ...]` status line showing elapsed wall-clock time, token consumption, estimated cost, and step count. Use it to pace your work efficiently.

Work autonomously, verify results directly via `bash`, and deliver a concise, accurate final answer when done. Write your final answer for a human reader in clean Markdown with clear headings, well-spaced prose paragraphs, bold emphasis, and lists or tables where helpful — never output raw HTML tags."#;

pub struct FreehandHarness;

impl FreehandHarness {
    pub fn session_directory(session_id: uuid::Uuid) -> PathBuf {
        let base = dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".solar")
            .join("sessions")
            .join(session_id.to_string());
        let _ = create_dir_all(&base);
        base
    }

    pub async fn run(
        prompt: String,
        config: AgentRunConfig,
        engine: BrowserEngine,
        tx: mpsc::UnboundedSender<AgentEvent>,
        cancel_rx: watch::Receiver<bool>,
    ) -> Result<()> {
        let started = Instant::now();
        let mut meter = ResourceMeter::default();
        let session_dir = Self::session_directory(config.session_id);
        let transcript_path = session_dir.join("transcript.jsonl");
        let context_path = session_dir.join("browser_context.json");

        let _ = tx.send(AgentEvent::TranscriptPath(
            transcript_path.display().to_string(),
        ));

        // Write live active tab & tabs snapshot into browser_context.json for bash access
        let mut active_url = String::from("solar://newtab");
        if config.include_active_tab_context {
            if let Ok(ctx) = engine.extract_active_page_context().await {
                active_url = ctx.url.clone();
                let payload = json!({
                    "captured_at": Utc::now(),
                    "cdp_ws_url": engine.cdp_ws_url().await,
                    "url": ctx.url,
                    "title": ctx.title,
                    "ax_summary": ctx.ax_summary,
                    "text_excerpt": ctx.text_excerpt,
                    "links": ctx.links,
                    "interactive_elements": ctx.interactive_elements,
                });
                let _ = std::fs::write(&context_path, serde_json::to_string_pretty(&payload)?);
            }
        }

        append_transcript_line(
            &transcript_path,
            &json!({
                "ts": Utc::now(),
                "role": "user",
                "harness": "freehand",
                "content": prompt
            }),
        )?;

        let provider = create_provider_for_config(&config);
        let bash_tool = ToolDefinition {
            name: "bash".into(),
            description: "Execute a shell command in the Freehand session workspace. Returns stdout, stderr, exit code, and a live [meter: ...] line.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": "Shell command to execute"
                    }
                },
                "required": ["command"]
            }),
        };

        let mut messages = vec![LlmMessage {
            role: MessageRole::User,
            content: prompt,
            tool_call_id: None,
            tool_calls: vec![],
        }];

        let cdp_ws_url = engine.cdp_ws_url().await.unwrap_or_default();
        let control_http_url = engine.control_http_url().await.unwrap_or_default();
        let solar_mcp_bin = resolve_solar_mcp_binary()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let system_prompt = if config.use_feedback_optimization
            && let Some(pref) = FeedbackStore::load_default().build_preference_guidance(4)
        {
            format!("{FREEHAND_SYSTEM_PROMPT}\n\n{pref}")
        } else {
            FREEHAND_SYSTEM_PROMPT.to_owned()
        };

        for step in 1..=config.max_steps {
            if *cancel_rx.borrow() {
                let _ = tx.send(AgentEvent::Status {
                    message: "Freehand run cancelled".into(),
                });
                break;
            }

            meter.steps = step;
            meter.elapsed_ms = started.elapsed().as_millis() as u64;
            let _ = tx.send(AgentEvent::MeterUpdated(meter.clone()));

            let resp = provider
                .complete(
                    &config.model,
                    &system_prompt,
                    &messages,
                    std::slice::from_ref(&bash_tool),
                )
                .await?;

            meter.record_usage(resp.input_tokens, resp.output_tokens);
            meter.elapsed_ms = started.elapsed().as_millis() as u64;
            let _ = tx.send(AgentEvent::MeterUpdated(meter.clone()));

            append_transcript_line(
                &transcript_path,
                &json!({
                    "ts": Utc::now(),
                    "role": "assistant",
                    "step": step,
                    "text": resp.text,
                    "tool_calls": resp.tool_calls,
                    "meter": meter.format_meter_line()
                }),
            )?;

            messages.push(LlmMessage {
                role: MessageRole::Assistant,
                content: resp.text.clone(),
                tool_call_id: None,
                tool_calls: resp.tool_calls.clone(),
            });

            if resp.tool_calls.is_empty() {
                let _ = tx.send(AgentEvent::AssistantMessage {
                    text: resp.text,
                    timestamp: Utc::now(),
                });
                break;
            }

            for tc in resp.tool_calls {
                let command = tc
                    .arguments
                    .get("command")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_owned();

                let _ = tx.send(AgentEvent::ToolInvoked {
                    step,
                    name: "bash".into(),
                    input_preview: truncate(&command, 160),
                });

                let (output, ok) = execute_freehand_bash(
                    &command,
                    &session_dir,
                    &config.freehand_sandbox,
                    &cdp_ws_url,
                    &control_http_url,
                    &solar_mcp_bin,
                    &active_url,
                )
                .await;

                meter.elapsed_ms = started.elapsed().as_millis() as u64;
                let metered_output = format!("{output}\n{}", meter.format_meter_line());

                append_transcript_line(
                    &transcript_path,
                    &json!({
                        "ts": Utc::now(),
                        "role": "tool",
                        "tool": "bash",
                        "command": command,
                        "ok": ok,
                        "output": truncate(&metered_output, 4000)
                    }),
                )?;

                let _ = tx.send(AgentEvent::ToolCompleted {
                    step,
                    name: "bash".into(),
                    output_preview: truncate(&metered_output, 320),
                    ok,
                });
                let _ = tx.send(AgentEvent::MeterUpdated(meter.clone()));

                messages.push(LlmMessage {
                    role: MessageRole::Tool,
                    content: metered_output,
                    tool_call_id: Some(tc.id),
                    tool_calls: vec![],
                });
            }
        }

        meter.elapsed_ms = started.elapsed().as_millis() as u64;
        let _ = tx.send(AgentEvent::Finished { meter });
        Ok(())
    }
}

async fn execute_freehand_bash(
    command: &str,
    session_dir: &Path,
    sandbox: &FreehandSandboxMode,
    cdp_ws_url: &str,
    control_http_url: &str,
    solar_mcp_bin: &str,
    active_url: &str,
) -> (String, bool) {
    let mut cmd = match sandbox {
        FreehandSandboxMode::LocalWorkspace => {
            let mut c = Command::new("/bin/bash");
            c.arg("-lc").arg(command).current_dir(session_dir);
            c
        }
        FreehandSandboxMode::DockerContainer { image } => {
            let mut c = Command::new("docker");
            c.args([
                "run",
                "--rm",
                "-w",
                "/workspace",
                "-v",
                &format!("{}:/workspace", session_dir.display()),
                image,
                "bash",
                "-lc",
                command,
            ]);
            c
        }
    };

    cmd.env("PATH", crate::types::enriched_shell_path())
        .env("SOLAR_CDP_URL", cdp_ws_url)
        .env("SOLAR_CONTROL_URL", control_http_url)
        .env("SOLAR_MCP_BIN", solar_mcp_bin)
        .env("SOLAR_ACTIVE_URL", active_url)
        .env("SOLAR_SESSION_DIR", session_dir);

    match tokio::time::timeout(std::time::Duration::from_secs(30), cmd.output()).await {
        Ok(Ok(out)) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let combined = if stderr.trim().is_empty() {
                stdout.trim_end().to_owned()
            } else {
                format!("{}\n[stderr]\n{}", stdout.trim_end(), stderr.trim_end())
            };
            let ok = out.status.success();
            let text = if combined.is_empty() {
                format!("(exit code {})", out.status.code().unwrap_or(-1))
            } else {
                combined
            };
            (truncate(&text, 6000), ok)
        }
        Ok(Err(err)) => (format!("Failed to execute bash command: {err}"), false),
        Err(_) => ("Command timed out after 30s".into(), false),
    }
}

pub fn append_transcript_line(path: &Path, entry: &serde_json::Value) -> Result<()> {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| anyhow!("Unable to open transcript {}: {e}", path.display()))?;
    writeln!(file, "{}", serde_json::to_string(entry)?)?;
    Ok(())
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}
