use std::time::Instant;

use anyhow::Result;
use chrono::Utc;
use solar_engine::BrowserEngine;
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

use crate::harness::freehand::FreehandHarness;
use crate::types::{AgentEvent, AgentRunConfig, ExternalCliKind, ResourceMeter};

/// Bridges external installed agent CLIs (Claude Code, Codex CLI, Gemini CLI)
/// directly into Solar's live browser session via `SOLAR_CDP_URL` and `browser_context.json`.
pub struct ExternalCliHarness;

impl ExternalCliHarness {
    pub async fn run(
        cli: ExternalCliKind,
        prompt: String,
        config: AgentRunConfig,
        engine: BrowserEngine,
        tx: mpsc::UnboundedSender<AgentEvent>,
        _cancel_rx: watch::Receiver<bool>,
    ) -> Result<()> {
        let started = Instant::now();
        let mut meter = ResourceMeter {
            steps: 1,
            ..Default::default()
        };

        let session_dir = FreehandHarness::session_directory(config.session_id);
        let context_path = session_dir.join("browser_context.json");
        let mut active_url = String::from("solar://newtab");
        if let Ok(ctx) = engine.extract_active_page_context().await {
            active_url = ctx.url.clone();
            let _ = std::fs::write(
                &context_path,
                serde_json::to_string_pretty(&ctx).unwrap_or_default(),
            );
        }

        let bin = cli.binary();
        let _ = tx.send(AgentEvent::ToolInvoked {
            step: 1,
            name: format!("cli:{bin}"),
            input_preview: format!("{bin} (with SOLAR_CDP_URL & browser_context.json)"),
        });

        let cdp_ws = engine.cdp_ws_url().await.unwrap_or_default();
        let enriched_prompt = format!(
            "{prompt}\n\n[Solar Browser Context File: {} | Active URL: {}]",
            context_path.display(),
            active_url
        );

        let mut cmd = Command::new(bin);
        match cli {
            ExternalCliKind::ClaudeCode => {
                cmd.args(["-p", &enriched_prompt]);
            }
            ExternalCliKind::Codex => {
                cmd.args(["exec", &enriched_prompt]);
            }
            ExternalCliKind::GeminiCli => {
                cmd.args(["-p", &enriched_prompt]);
            }
        }

        cmd.current_dir(&session_dir)
            .env("SOLAR_CDP_URL", &cdp_ws)
            .env("SOLAR_ACTIVE_URL", &active_url)
            .env("SOLAR_CONTEXT_FILE", &context_path);

        match cmd.output().await {
            Ok(output) => {
                meter.elapsed_ms = started.elapsed().as_millis() as u64;
                let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                let ok = output.status.success();
                let body = if !stdout.is_empty() {
                    stdout
                } else if !stderr.is_empty() {
                    stderr
                } else {
                    format!("{bin} exited with status {}", output.status)
                };

                let _ = tx.send(AgentEvent::ToolCompleted {
                    step: 1,
                    name: format!("cli:{bin}"),
                    output_preview: body.chars().take(260).collect(),
                    ok,
                });
                let _ = tx.send(AgentEvent::AssistantMessage {
                    text: body,
                    timestamp: Utc::now(),
                });
                let _ = tx.send(AgentEvent::Finished { meter });
            }
            Err(err) => {
                meter.elapsed_ms = started.elapsed().as_millis() as u64;
                let msg = format!(
                    "Could not launch external harness `{bin}`: {err}. Install `{bin}` on your PATH or switch to the Freehand or Browser Agent harness."
                );
                let _ = tx.send(AgentEvent::ToolCompleted {
                    step: 1,
                    name: format!("cli:{bin}"),
                    output_preview: msg.clone(),
                    ok: false,
                });
                let _ = tx.send(AgentEvent::Error(msg));
                let _ = tx.send(AgentEvent::Finished { meter });
            }
        }
        Ok(())
    }
}
