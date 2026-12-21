use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::Result;
use solar_engine::BrowserEngine;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

use crate::harness::freehand::FreehandHarness;
use crate::types::{
    AgentEvent, AgentRunConfig, CustomCliAgent, ExternalCliKind, ResourceMeter,
    enriched_shell_path,
};

/// Bridges external installed agent CLIs (Claude Code, Antigravity CLI, Codex CLI, Gemini CLI,
/// and user-defined custom CLIs) directly into Solar's live browser session via `SOLAR_CDP_URL`
/// and `browser_context.json`, streaming responses directly into the chat bubble.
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
        let (args_template, stream_claude_json, fast_extra_args): (&str, bool, Vec<String>) =
            match cli {
                ExternalCliKind::ClaudeCode => (
                    "-p {prompt} --output-format stream-json --verbose --include-partial-messages",
                    true,
                    vec![
                        "--strict-mcp-config".into(),
                        "--mcp-config".into(),
                        r#"{"mcpServers":{}}"#.into(),
                        "--disable-slash-commands".into(),
                        "--setting-sources".into(),
                        String::new(),
                        "--no-session-persistence".into(),
                    ],
                ),
                ExternalCliKind::Antigravity => (
                    "-p {prompt} --output-format text",
                    false,
                    vec!["--disable-slash-commands".into()],
                ),
                ExternalCliKind::Codex => ("exec {prompt}", false, vec![]),
                ExternalCliKind::GeminiCli => ("-p {prompt}", false, vec![]),
            };
        let spec = CustomCliAgent::new(cli.label(), cli.binary(), args_template);
        Self::run_internal(
            spec,
            stream_claude_json,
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
        Self::run_internal(spec, false, vec![], prompt, config, engine, tx, cancel_rx).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_internal(
        spec: CustomCliAgent,
        stream_claude_json: bool,
        extra_args: Vec<String>,
        prompt: String,
        config: AgentRunConfig,
        engine: BrowserEngine,
        tx: mpsc::UnboundedSender<AgentEvent>,
        mut cancel_rx: watch::Receiver<bool>,
    ) -> Result<()> {
        let started = Instant::now();
        let mut meter = ResourceMeter {
            steps: 1,
            ..Default::default()
        };

        let session_dir = FreehandHarness::session_directory(config.session_id);
        let context_path = session_dir.join("browser_context.json");
        let mut active_url = String::from("solar://newtab");
        let mut page_snippet = String::new();
        if config.include_active_tab_context
            && let Ok(ctx) = engine.extract_active_page_context().await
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
        let context_file_str = context_path.display().to_string();
        let enriched_prompt = format!(
            "{prompt}\n\n[Solar Browser Context File: {context_file_str} | SOLAR_CDP_URL: {cdp_ws}]{page_snippet}"
        );

        let mut args = spec.build_args(&enriched_prompt, &active_url, &cdp_ws, &context_file_str);
        args.extend(extra_args);

        let mut cmd = Command::new(&bin_path);
        cmd.args(&args)
            .current_dir(&session_dir)
            .env("PATH", enriched_shell_path())
            .env("SOLAR_CDP_URL", &cdp_ws)
            .env("SOLAR_ACTIVE_URL", &active_url)
            .env("SOLAR_CONTEXT_FILE", &context_path)
            .env_remove("CLAUDECODE")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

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

        let mut accumulated = String::new();
        let mut cancelled = false;
        let mut timed_out = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);

        if let Some(mut out) = stdout {
            if stream_claude_json {
                let mut lines = BufReader::new(out).lines();
                let mut fallback_result: Option<String> = None;
                loop {
                    tokio::select! {
                        _ = tokio::time::sleep_until(deadline) => {
                            timed_out = true;
                            let _ = child.kill().await;
                            break;
                        }
                        _ = cancel_rx.changed() => {
                            cancelled = true;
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
                                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
                                        match val.get("type").and_then(|v| v.as_str()) {
                                            Some("stream_event") => {
                                                if let Some(ev) = val.get("event")
                                                    && ev.get("type").and_then(|v| v.as_str()) == Some("content_block_delta")
                                                    && let Some(delta_text) = ev
                                                        .get("delta")
                                                        .and_then(|d| d.get("text"))
                                                        .and_then(|t| t.as_str())
                                                    && !delta_text.is_empty()
                                                {
                                                    accumulated.push_str(delta_text);
                                                    let _ = tx.send(AgentEvent::AssistantDelta {
                                                        text: delta_text.to_owned(),
                                                    });
                                                }
                                            }
                                            Some("result") => {
                                                if let Some(res_text) = val.get("result").and_then(|v| v.as_str())
                                                    && !res_text.is_empty()
                                                {
                                                    fallback_result = Some(res_text.to_owned());
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                                Ok(None) | Err(_) => break,
                            }
                        }
                    }
                }
                if accumulated.is_empty()
                    && !cancelled
                    && !timed_out
                    && let Some(res_text) = fallback_result
                {
                    accumulated = res_text.clone();
                    let _ = tx.send(AgentEvent::AssistantDelta { text: res_text });
                }
            } else {
                let mut buf = [0u8; 1024];
                loop {
                    tokio::select! {
                        _ = tokio::time::sleep_until(deadline) => {
                            timed_out = true;
                            let _ = child.kill().await;
                            break;
                        }
                        _ = cancel_rx.changed() => {
                            cancelled = true;
                            let _ = child.kill().await;
                            break;
                        }
                        read_res = out.read(&mut buf) => {
                            match read_res {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    let chunk = String::from_utf8_lossy(&buf[..n]).to_string();
                                    if !chunk.is_empty() {
                                        accumulated.push_str(&chunk);
                                        let _ = tx.send(AgentEvent::AssistantDelta { text: chunk });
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

        if cancelled {
            let _ = tx.send(AgentEvent::Status {
                message: format!("Stopped {}", spec.name),
            });
        } else if timed_out {
            let _ = tx.send(AgentEvent::Error(format!(
                "{} timed out after 120s.",
                spec.name
            )));
        } else {
            let ok = status.map(|s| s.success()).unwrap_or(false);
            if accumulated.trim().is_empty() {
                if !stderr_text.is_empty() {
                    if ok {
                        accumulated = stderr_text.clone();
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
            meter.record_usage(
                (enriched_prompt.len() / 4) as u64,
                (accumulated.len() / 4) as u64,
            );
            let _ = tx.send(AgentEvent::MeterUpdated(meter.clone()));
        }

        let _ = tx.send(AgentEvent::Finished { meter });
        Ok(())
    }
}
