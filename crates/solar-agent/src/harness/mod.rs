pub mod browser;
pub mod external_cli;
pub mod freehand;

use anyhow::Result;
use solar_engine::BrowserEngine;
use tokio::sync::{mpsc, watch};

use crate::types::{AgentEvent, AgentRunConfig, HarnessKind};

pub async fn run_agent(
    prompt: String,
    config: AgentRunConfig,
    engine: BrowserEngine,
    tx: mpsc::UnboundedSender<AgentEvent>,
    cancel_rx: watch::Receiver<bool>,
) -> Result<()> {
    let result = match config.harness.clone() {
        HarnessKind::Freehand => {
            freehand::FreehandHarness::run(prompt, config, engine, tx.clone(), cancel_rx).await
        }
        HarnessKind::BrowserAgent => {
            browser::StructuredBrowserHarness::run(prompt, config, engine, tx.clone(), cancel_rx)
                .await
        }
        HarnessKind::ExternalCli(cli) => {
            external_cli::ExternalCliHarness::run(
                cli,
                prompt,
                config,
                engine,
                tx.clone(),
                cancel_rx,
            )
            .await
        }
        HarnessKind::CustomCli(spec) => {
            external_cli::ExternalCliHarness::run_custom(
                spec,
                prompt,
                config,
                engine,
                tx.clone(),
                cancel_rx,
            )
            .await
        }
    };

    if let Err(err) = result {
        let _ = tx.send(AgentEvent::Error(err.to_string()));
    }
    Ok(())
}
