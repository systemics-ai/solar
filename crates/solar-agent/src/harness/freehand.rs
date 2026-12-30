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
- Environment variables: `SOLAR_CDP_URL` (live Chromium DevTools WebSocket), `SOLAR_CONTROL_URL`, `SOLAR_MCP_BIN` (path to fast native `solar-mcp` CLI), `SOLAR_ACTIVE_URL`, `SOLAR_SESSION_DIR`.
- Fast browser CLI (`$SOLAR_MCP_BIN`, <10ms per call, always outputs JSON — no `--json` flag needed): `tabs`, `open <url>`, `navigate <url>`, `focus <id>`, `close <id>`, `snapshot`, `click`, `type`, `key`, `scroll`, `select`, `wait`, `eval`, `run '<json_steps>' [--snapshot]`. `snapshot` includes `href` on `<a>` links. Stateless CLI calls should pass `--target <id>` to pin a specific tab across commands (or use `run` to batch multi-step flows over one CDP session).

Every tool result ends with a `[meter: ...]` status line showing elapsed wall-clock time, token consumption, estimated cost, and step count. Use it to pace your work efficiently.

Work autonomously, verify results directly via `bash`, and deliver a concise, accurate final answer when done. Write your final answer for a human reader in clean Markdown with clear headings, well-spaced prose paragraphs, bold emphasis, and lists or tables where helpful — never output raw HTML tags."#;

pub struct FreehandHarness;

impl FreehandHarness {
    pub fn session_directory(session_id: uuid::Uuid) -> PathBuf {
        let root = dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".solar")
            .join("sessions");
        let _ = create_dir_all(&root);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700));
        }
        prune_old_sessions(&root, 50);
        let base = root.join(session_id.to_string());
        let _ = create_dir_all(&base);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o700));
        }
        base
    }

    pub async fn run(
        prompt: String,
        config: AgentRunConfig,
        engine: BrowserEngine,
        tx: mpsc::UnboundedSender<AgentEvent>,
        mut cancel_rx: watch::Receiver<bool>,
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
            if let Ok(Ok(ctx)) = tokio::time::timeout(
                std::time::Duration::from_secs(4),
                engine.extract_active_page_context(),
            )
            .await
            {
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
        let control_token = engine.control_token().await.unwrap_or_default();
        let solar_mcp_bin = resolve_solar_mcp_binary()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let base_prompt = if cfg!(target_os = "windows") {
            format!(
                "{FREEHAND_SYSTEM_PROMPT}\n\nNote: On Windows, the `bash` tool executes commands via PowerShell (`pwsh`/`powershell.exe -NoProfile -NonInteractive -Command`). Use PowerShell syntax or invoke `$env:SOLAR_MCP_BIN`."
            )
        } else {
            FREEHAND_SYSTEM_PROMPT.to_owned()
        };
        let system_prompt = if config.use_feedback_optimization
            && let Some(pref) = FeedbackStore::load_default().build_preference_guidance(4)
        {
            format!("{base_prompt}\n\n{pref}")
        } else {
            base_prompt
        };

        let mut emitted_final = false;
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

            let resp = tokio::select! {
                _ = cancel_rx.changed() => {
                    let _ = tx.send(AgentEvent::Status {
                        message: "Freehand run cancelled".into(),
                    });
                    break;
                }
                res = provider.complete(
                    &config.model,
                    &system_prompt,
                    &messages,
                    std::slice::from_ref(&bash_tool),
                ) => res?,
            };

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
                emitted_final = true;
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
                    &control_token,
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

        if !emitted_final && !*cancel_rx.borrow() {
            messages.push(LlmMessage {
                role: MessageRole::User,
                content: "Step budget reached. Synthesize your findings now in clean Markdown without calling any tools.".into(),
                tool_call_id: None,
                tool_calls: vec![],
            });
            meter.elapsed_ms = started.elapsed().as_millis() as u64;
            let synth_res = tokio::select! {
                _ = cancel_rx.changed() => None,
                res = provider.complete(&config.model, &system_prompt, &messages, &[]) => Some(res),
            };
            if let Some(Ok(final_resp)) = synth_res {
                meter.record_usage(final_resp.input_tokens, final_resp.output_tokens);
                meter.elapsed_ms = started.elapsed().as_millis() as u64;
                let _ = append_transcript_line(
                    &transcript_path,
                    &json!({
                        "ts": Utc::now(),
                        "role": "assistant",
                        "step": config.max_steps + 1,
                        "text": final_resp.text,
                        "tool_calls": [],
                        "meter": meter.format_meter_line()
                    }),
                );
                let _ = tx.send(AgentEvent::MeterUpdated(meter.clone()));
                if !final_resp.text.trim().is_empty() {
                    let _ = tx.send(AgentEvent::AssistantMessage {
                        text: final_resp.text,
                        timestamp: Utc::now(),
                    });
                }
            }
        }

        meter.elapsed_ms = started.elapsed().as_millis() as u64;
        let _ = tx.send(AgentEvent::Finished { meter });
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_freehand_bash(
    command: &str,
    session_dir: &Path,
    sandbox: &FreehandSandboxMode,
    cdp_ws_url: &str,
    control_http_url: &str,
    control_token: &str,
    solar_mcp_bin: &str,
    active_url: &str,
) -> (String, bool) {
    let is_docker = matches!(sandbox, FreehandSandboxMode::DockerContainer { .. });
    let eff_cdp = if is_docker {
        cdp_ws_url
            .replace("127.0.0.1", "host.docker.internal")
            .replace("localhost", "host.docker.internal")
    } else {
        cdp_ws_url.to_owned()
    };
    let eff_ctrl = if is_docker {
        control_http_url
            .replace("127.0.0.1", "host.docker.internal")
            .replace("localhost", "host.docker.internal")
    } else {
        control_http_url.to_owned()
    };
    let eff_mcp = if is_docker { "" } else { solar_mcp_bin };

    let mut cmd = match sandbox {
        FreehandSandboxMode::LocalWorkspace => {
            #[cfg(windows)]
            {
                let shell = crate::types::resolve_cli_binary("pwsh")
                    .unwrap_or_else(|| PathBuf::from("powershell.exe"));
                let mut c = Command::new(shell);
                c.args(["-NoProfile", "-NonInteractive", "-Command", command])
                    .current_dir(session_dir)
                    .creation_flags(0x0800_0000); // CREATE_NO_WINDOW
                c
            }
            #[cfg(not(windows))]
            {
                let mut c = Command::new("/bin/bash");
                c.arg("-lc").arg(command).current_dir(session_dir);
                c
            }
        }
        FreehandSandboxMode::DockerContainer { image } => {
            let mut c = Command::new("docker");
            c.args([
                "run",
                "--rm",
                "--add-host=host.docker.internal:host-gateway",
                "-w",
                "/workspace",
                "-v",
                &format!("{}:/workspace", session_dir.display()),
                image,
                "bash",
                "-lc",
                command,
            ]);
            #[cfg(windows)]
            c.creation_flags(0x0800_0000);
            c
        }
    };

    cmd.env("PATH", crate::types::enriched_shell_path())
        .env("SOLAR_CDP_URL", &eff_cdp)
        .env("SOLAR_CONTROL_URL", &eff_ctrl)
        .env("SOLAR_MCP_BIN", eff_mcp)
        .env("SOLAR_ACTIVE_URL", active_url)
        .env("SOLAR_SESSION_DIR", session_dir)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if !is_docker {
        cmd.env("SOLAR_CONTROL_TOKEN", control_token);
    }
    #[cfg(unix)]
    cmd.process_group(0);

    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => return (format!("Failed to execute bash command: {err}"), false),
    };
    let pid = child.id();

    match tokio::time::timeout(std::time::Duration::from_secs(30), child.wait_with_output()).await {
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
        Err(_) => {
            kill_process_group(pid);
            ("Command timed out after 30s".into(), false)
        }
    }
}

fn kill_process_group(pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(id) = pid
        && id > 1
        && id <= i32::MAX as u32
    {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        unsafe {
            let _ = kill(-(id as i32), 9);
        }
    }
    #[cfg(windows)]
    if let Some(id) = pid
        && id > 0
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &id.to_string()])
            .creation_flags(0x0800_0000)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(not(any(unix, windows)))]
    let _ = pid;
}

fn prune_old_sessions(root: &Path, keep_max: usize) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let mut dirs_with_mtime: Vec<(std::time::SystemTime, PathBuf)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let p = e.path();
            if !p.is_dir() {
                return None;
            }
            let mtime = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(std::time::UNIX_EPOCH);
            Some((mtime, p))
        })
        .collect();
    if dirs_with_mtime.len() <= keep_max {
        return;
    }
    dirs_with_mtime.sort_by_key(|(t, _)| *t);
    let remove_count = dirs_with_mtime.len() - keep_max;
    for (_, path) in dirs_with_mtime.into_iter().take(remove_count) {
        let _ = std::fs::remove_dir_all(path);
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
