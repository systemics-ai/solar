use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde_json::Value;
use solar_engine::BrowserEngine;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

use crate::feedback::FeedbackStore;
use crate::harness::freehand::{FreehandHarness, append_transcript_line};
use crate::types::{
    AgentEvent, AgentRunConfig, AgentSpeedProfile, CustomCliAgent, ExternalCliKind, ResourceMeter,
    enriched_shell_path, is_disallowed_model_id, resolve_solar_mcp_binary,
};

/// Builds `--model` (and optional `--effort`) arguments for Antigravity CLI (`agy`).
/// Models that already encode an effort suffix (e.g. `gemini-4-neon-high`) must NOT
/// also receive `--effort`, or `agy` rejects the invocation as conflicting.
pub fn build_agy_model_args(config_model: &str, speed: AgentSpeedProfile) -> Vec<String> {
    let trimmed = config_model.trim();
    let chosen_model = if !trimmed.is_empty()
        && !is_disallowed_model_id(trimmed)
        && (trimmed.starts_with("gemini-") || trimmed.contains("orchestrator"))
    {
        trimmed
    } else {
        speed.agy_model()
    };
    let has_effort_suffix = [
        "-none", "-low", "-medium", "-high", "-xhigh", "-max",
    ]
    .iter()
    .any(|suffix| chosen_model.ends_with(suffix));
    if has_effort_suffix {
        vec!["--model".into(), chosen_model.into()]
    } else {
        vec![
            "--model".into(),
            chosen_model.into(),
            "--effort".into(),
            speed.effort_flag().into(),
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamProtocol {
    PlainText,
    AgyStreamJson,
}

#[derive(Debug, Default)]
pub struct StreamParseState {
    pub accumulated: String,
    pub fallback_result: Option<String>,
}

/// Bridges external installed agent CLIs (Antigravity CLI, Codex CLI, Gemini CLI,
/// and user-defined custom CLIs) directly into Solar's live browser session via `solar-mcp`,
/// `SOLAR_CDP_URL`, `SOLAR_CONTROL_URL`, and `browser_context.json`, streaming progress live.
pub struct ExternalCliHarness;

impl ExternalCliHarness {
    pub async fn run(
        cli: ExternalCliKind,
        prompt: String,
        config: AgentRunConfig,
        engine: BrowserEngine,
        tx: mpsc::UnboundedSender<AgentEvent>,
        cancel_rx: watch::Receiver<bool>,
    ) -> Result<()> {
        let speed = config.speed_profile;

        let (args_template, protocol, fast_extra_args): (&str, StreamProtocol, Vec<String>) =
            match cli {
                ExternalCliKind::Antigravity => (
                    "-p {prompt} --output-format stream-json --dangerously-skip-permissions --disable-slash-commands",
                    StreamProtocol::AgyStreamJson,
                    build_agy_model_args(&config.model, speed),
                ),
                ExternalCliKind::Codex => {
                    let trimmed_model = config.model.trim();
                    let mut extra = Vec::new();
                    if !trimmed_model.is_empty()
                        && trimmed_model != "solar-local-planner"
                        && !is_disallowed_model_id(trimmed_model)
                    {
                        extra.extend(["--model".into(), trimmed_model.into()]);
                    }
                    ("exec {prompt}", StreamProtocol::PlainText, extra)
                }
                ExternalCliKind::GeminiCli => {
                    let trimmed_model = config.model.trim();
                    let mut extra = Vec::new();
                    if !trimmed_model.is_empty()
                        && trimmed_model != "solar-local-planner"
                        && !is_disallowed_model_id(trimmed_model)
                    {
                        extra.extend(["--model".into(), trimmed_model.into()]);
                    }
                    ("-p {prompt} --yolo", StreamProtocol::PlainText, extra)
                }
            };
        let spec = CustomCliAgent::new(cli.label(), cli.binary(), args_template);
        Self::run_internal(
            spec,
            protocol,
            fast_extra_args,
            prompt,
            config,
            engine,
            tx,
            cancel_rx,
        )
        .await
    }

    pub async fn run_custom(
        spec: CustomCliAgent,
        prompt: String,
        config: AgentRunConfig,
        engine: BrowserEngine,
        tx: mpsc::UnboundedSender<AgentEvent>,
        cancel_rx: watch::Receiver<bool>,
    ) -> Result<()> {
        Self::run_internal(
            spec,
            StreamProtocol::PlainText,
            vec![],
            prompt,
            config,
            engine,
            tx,
            cancel_rx,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_internal(
        spec: CustomCliAgent,
        protocol: StreamProtocol,
        extra_args: Vec<String>,
        prompt: String,
        config: AgentRunConfig,
        engine: BrowserEngine,
        tx: mpsc::UnboundedSender<AgentEvent>,
        mut cancel_rx: watch::Receiver<bool>,
    ) -> Result<()> {
        let started = Instant::now();
        let mut meter = ResourceMeter {
            steps: 0,
            ..Default::default()
        };

        let session_dir = FreehandHarness::session_directory(config.session_id);
        let transcript_path = session_dir.join("transcript.jsonl");
        let context_path = session_dir.join("browser_context.json");
        let _ = tx.send(AgentEvent::TranscriptPath(
            transcript_path.display().to_string(),
        ));
        let _ = append_transcript_line(
            &transcript_path,
            &serde_json::json!({
                "ts": chrono::Utc::now(),
                "role": "user",
                "harness": spec.name,
                "content": prompt
            }),
        );
        let mut active_url = String::from("solar://newtab");
        let mut page_snippet = String::new();
        if config.include_active_tab_context
            && let Ok(Ok(ctx)) = tokio::time::timeout(
                Duration::from_secs(4),
                engine.extract_active_page_context(),
            )
            .await
        {
            active_url = ctx.url.clone();
            let excerpt: String = ctx.text_excerpt.chars().take(1800).collect();
            page_snippet = format!(
                "\nActive Tab Title: {}\nActive Tab URL: {}\nAX Summary: {}\nVisible Text Excerpt:\n{}",
                ctx.title, ctx.url, ctx.ax_summary, excerpt
            );
            let _ = std::fs::write(
                &context_path,
                serde_json::to_string_pretty(&ctx).unwrap_or_default(),
            );
        }

        let bin_name = spec.binary.clone();
        let Some(bin_path) = spec.resolve_binary() else {
            meter.elapsed_ms = started.elapsed().as_millis() as u64;
            let msg = format!(
                "`{bin_name}` was not found in Homebrew, ~/.local/bin, or PATH. Install `{bin_name}` or edit your custom CLI path."
            );
            let _ = tx.send(AgentEvent::Error(msg));
            let _ = tx.send(AgentEvent::Finished { meter });
            return Ok(());
        };

        let cdp_ws = engine.cdp_ws_url().await.unwrap_or_default();
        let control_url = engine.control_http_url().await.unwrap_or_default();
        let control_token = engine.control_token().await.unwrap_or_default();
        let solar_mcp_bin = resolve_solar_mcp_binary()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let context_file_str = context_path.display().to_string();

        let control_directive = if !solar_mcp_bin.is_empty() {
            format!(
                "\n\n[Solar Live Browser Control]\n\
                 Live CLI: `{solar_mcp_bin}` (<10ms per command)\n\
                 Commands: tabs | open <url> | navigate <url> [--target <id>] | focus <id> | close <id> | snapshot [url] [--target <id>] | \
                 click [--selector <css>|--text <t>|--index <n>|--xy x,y] | type <text> [--selector <css>] [--clear] [--submit] | \
                 key <KeyName> | scroll [--selector <css>] [--dy <px>] [--dx <px>] [--to top|bottom] | \
                 select <val> --selector <css> | wait [--selector <css>|--text <t>|--url <s>] | eval <js> | run '<json_steps>' [--snapshot]\n\
                 Act immediately on the live Solar browser using `{solar_mcp_bin}` via shell (or direct `solar_*` MCP tools if already eager). \
                 Prefer `run` / `solar_run_steps` to batch multi-step flows into one round-trip over a single CDP session. \
                 NEVER search for skill files, MCP JSON schemas, or external browser CLIs (agent-browser, Playwright). \
                 Batch steps tightly and answer concisely. \
                 Write your final answer for a human reader in clean Markdown with clear headings, well-spaced prose paragraphs, bold emphasis, and lists or tables where helpful — never output raw HTML tags."
            )
        } else {
            String::new()
        };

        let preference_guidance = if config.use_feedback_optimization {
            FeedbackStore::load_default()
                .build_preference_guidance(4)
                .map(|b| format!("\n\n{b}"))
                .unwrap_or_default()
        } else {
            String::new()
        };

        let enriched_prompt = format!(
            "{prompt}{control_directive}{preference_guidance}\n\n[Solar Browser Context File: {context_file_str} | SOLAR_CDP_URL: {cdp_ws}]{page_snippet}"
        );

        let mut args = spec.build_args(&enriched_prompt, &active_url, &cdp_ws, &context_file_str);
        args.extend(extra_args);

        let mut cmd = Command::new(&bin_path);
        cmd.args(&args)
            .current_dir(&session_dir)
            .env("PATH", enriched_shell_path())
            .env("SOLAR_CDP_URL", &cdp_ws)
            .env("SOLAR_CONTROL_URL", &control_url)
            .env("SOLAR_CONTROL_TOKEN", &control_token)
            .env("SOLAR_MCP_BIN", &solar_mcp_bin)
            .env("SOLAR_ACTIVE_URL", &active_url)
            .env("SOLAR_CONTEXT_FILE", &context_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(err) => {
                meter.elapsed_ms = started.elapsed().as_millis() as u64;
                let msg = format!("Failed to spawn {}: {err}", bin_path.display());
                let _ = tx.send(AgentEvent::Error(msg));
                let _ = tx.send(AgentEvent::Finished { meter });
                return Ok(());
            }
        };

        meter.steps = 1;
        meter.elapsed_ms = started.elapsed().as_millis() as u64;
        let _ = tx.send(AgentEvent::MeterUpdated(meter.clone()));

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        // Drain stderr concurrently so the child never blocks on a full stderr pipe.
        let stderr_task = tokio::spawn(async move {
            let mut buf = String::new();
            if let Some(mut err) = stderr {
                let _ = err.read_to_string(&mut buf).await;
            }
            buf
        });

        let mut state = StreamParseState::default();
        let mut cancelled = false;
        let mut timed_out = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(240);

        if let Some(mut out) = stdout {
            match protocol {
                StreamProtocol::AgyStreamJson => {
                    let mut lines = BufReader::new(out).lines();
                    loop {
                        tokio::select! {
                            _ = tokio::time::sleep_until(deadline) => {
                                timed_out = true;
                                kill_child_group(child.id());
                                let _ = child.kill().await;
                                break;
                            }
                            _ = cancel_rx.changed() => {
                                cancelled = true;
                                kill_child_group(child.id());
                                let _ = child.kill().await;
                                break;
                            }
                            line_res = lines.next_line() => {
                                match line_res {
                                    Ok(Some(line)) => {
                                        let trimmed = line.trim();
                                        if trimmed.is_empty() {
                                            continue;
                                        }
                                        meter.elapsed_ms = started.elapsed().as_millis() as u64;
                                        parse_agy_stream_line(trimmed, &mut state, &mut meter, &tx);
                                    }
                                    Ok(None) | Err(_) => break,
                                }
                            }
                        }
                    }
                    if state.accumulated.is_empty()
                        && !cancelled
                        && !timed_out
                        && let Some(res_text) = state.fallback_result.take()
                    {
                        state.accumulated = res_text.clone();
                        let _ = tx.send(AgentEvent::AssistantDelta { text: res_text });
                    }
                }
                StreamProtocol::PlainText => {
                    let mut buf = [0u8; 1024];
                    loop {
                        tokio::select! {
                            _ = tokio::time::sleep_until(deadline) => {
                                timed_out = true;
                                kill_child_group(child.id());
                                let _ = child.kill().await;
                                break;
                            }
                            _ = cancel_rx.changed() => {
                                cancelled = true;
                                kill_child_group(child.id());
                                let _ = child.kill().await;
                                break;
                            }
                            read_res = out.read(&mut buf) => {
                                match read_res {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => {
                                        let chunk = String::from_utf8_lossy(&buf[..n]).to_string();
                                        if !chunk.is_empty() {
                                            state.accumulated.push_str(&chunk);
                                            let _ = tx.send(AgentEvent::AssistantDelta { text: chunk });
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let status = child.wait().await.ok();
        let stderr_text = stderr_task.await.unwrap_or_default().trim().to_owned();
        meter.elapsed_ms = started.elapsed().as_millis() as u64;
        if meter.steps == 0 {
            meter.steps = 1;
        }

        if cancelled {
            let _ = tx.send(AgentEvent::Status {
                message: format!("Stopped {}", spec.name),
            });
        } else if timed_out {
            let _ = tx.send(AgentEvent::Error(format!(
                "{} timed out after 240s.",
                spec.name
            )));
        } else {
            let ok = status.map(|s| s.success()).unwrap_or(false);
            if state.accumulated.trim().is_empty() {
                if !stderr_text.is_empty() {
                    if ok {
                        state.accumulated = stderr_text.clone();
                        let _ = tx.send(AgentEvent::AssistantDelta { text: stderr_text });
                    } else {
                        let _ = tx.send(AgentEvent::Error(stderr_text));
                    }
                } else if !ok {
                    let _ = tx.send(AgentEvent::Error(format!(
                        "{} exited with status {:?}",
                        spec.name,
                        status.and_then(|s| s.code())
                    )));
                }
            }
            if meter.total_tokens() == 0 {
                meter.record_usage(
                    (enriched_prompt.len() / 4) as u64,
                    (state.accumulated.len() / 4) as u64,
                );
            }
            if !state.accumulated.trim().is_empty() {
                let _ = append_transcript_line(
                    &transcript_path,
                    &serde_json::json!({
                        "ts": chrono::Utc::now(),
                        "role": "assistant",
                        "harness": spec.name,
                        "text": state.accumulated,
                        "meter": meter.format_meter_line()
                    }),
                );
            }
            let _ = tx.send(AgentEvent::MeterUpdated(meter.clone()));
        }

        let _ = tx.send(AgentEvent::Finished { meter });
        Ok(())
    }
}

pub(crate) fn kill_child_group(pid: Option<u32>) {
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
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(any(unix, windows)))]
    let _ = pid;
}

pub fn parse_agy_stream_line(
    line: &str,
    state: &mut StreamParseState,
    meter: &mut ResourceMeter,
    tx: &mpsc::UnboundedSender<AgentEvent>,
) {
    let Ok(val) = serde_json::from_str::<Value>(line) else {
        return;
    };
    match val.get("event").and_then(Value::as_str) {
        Some("step_update") => {
            let Some(su) = val.get("step_update") else {
                return;
            };
            let step = su.get("step_index").and_then(Value::as_u64).unwrap_or(0) as usize;
            let step_state = su.get("state").and_then(Value::as_str).unwrap_or("");
            let step_type = su.get("step_type").and_then(Value::as_str).unwrap_or("");

            if step_type == "tool" {
                let raw_name = su
                    .get("tool_name")
                    .and_then(Value::as_str)
                    .or_else(|| su.pointer("/tool_info/name").and_then(Value::as_str))
                    .unwrap_or("tool");
                let params = su.pointer("/tool_info/parameters");
                let preview = format_tool_preview(raw_name, params);

                if step_state == "ACTIVE" {
                    meter.steps += 1;
                    let _ = tx.send(AgentEvent::ToolInvoked {
                        step,
                        name: raw_name.to_owned(),
                        input_preview: preview,
                    });
                    let _ = tx.send(AgentEvent::MeterUpdated(meter.clone()));
                } else if matches!(step_state, "DONE" | "ERROR") {
                    let output = su
                        .pointer("/tool_info/output")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let ok = step_state != "ERROR" && !has_nonzero_exit_code(output);
                    let _ = tx.send(AgentEvent::ToolCompleted {
                        step,
                        name: raw_name.to_owned(),
                        output_preview: truncate_str(output.trim(), 220),
                        ok,
                    });
                }
            } else if step_type == "agent_response" {
                if let Some(delta) = su.get("text_delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    state.accumulated.push_str(delta);
                    let _ = tx.send(AgentEvent::AssistantDelta {
                        text: delta.to_owned(),
                    });
                }
            }

            if step_state == "DONE"
                && let Some(usage) = su.get("usage")
            {
                let input = usage.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                let output = usage
                    .get("output_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if input > 0 || output > 0 {
                    meter.record_usage(input, output);
                    let _ = tx.send(AgentEvent::MeterUpdated(meter.clone()));
                }
            }
        }
        Some("result") => {
            if let Some(res) = val.pointer("/result/response").and_then(Value::as_str)
                && !res.is_empty()
            {
                state.fallback_result = Some(res.to_owned());
            }
            if meter.total_tokens() == 0
                && let Some(usage) = val.pointer("/result/usage")
            {
                let input = usage.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                let output = usage
                    .get("output_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if input > 0 || output > 0 {
                    meter.record_usage(input, output);
                    let _ = tx.send(AgentEvent::MeterUpdated(meter.clone()));
                }
            }
        }
        _ => {}
    }
}

fn format_tool_preview(name: &str, params: Option<&Value>) -> String {
    let Some(obj) = params.and_then(Value::as_object) else {
        return String::new();
    };
    let raw = match name {
        "run_command" => obj.get("CommandLine").and_then(Value::as_str),
        "search_web" => obj.get("query").and_then(Value::as_str),
        "read_file" | "write_file" | "edit_file" => obj
            .get("Path")
            .and_then(Value::as_str)
            .and_then(|p| std::path::Path::new(p).file_name().and_then(|f| f.to_str())),
        _ => obj
            .get("url")
            .or_else(|| obj.get("selector"))
            .or_else(|| obj.get("text"))
            .and_then(Value::as_str),
    };
    raw.map(|s| truncate_str(s.trim(), 72)).unwrap_or_default()
}

fn has_nonzero_exit_code(output: &str) -> bool {
    if let Some(rest) = output.strip_prefix("Command exited with code ") {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(code) = digits.parse::<i32>() {
            return code != 0;
        }
    }
    false
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max_chars {
        flat
    } else {
        let mut out: String = flat.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}
