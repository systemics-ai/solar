pub mod browser;
pub mod external_cli;
pub mod freehand;
pub mod swarm;

use anyhow::Result;
use solar_engine::BrowserEngine;
use tokio::sync::{mpsc, watch};

use crate::types::{AgentEvent, AgentRunConfig, ExternalCliKind, HarnessKind, ProviderKind};

pub fn is_gemini_antigravity_oauth(config: &AgentRunConfig) -> bool {
    if config.provider != ProviderKind::Gemini {
        return false;
    }
    crate::oauth::resolve_provider_auth(ProviderKind::Gemini).is_some_and(|auth| {
        (auth.auth_method == "oauth_antigravity" || auth.token == "oauth:antigravity")
            && ExternalCliKind::Antigravity.is_installed()
    })
}

pub(crate) async fn run_leaf_agent(
    prompt: String,
    config: AgentRunConfig,
    engine: BrowserEngine,
    tx: mpsc::UnboundedSender<AgentEvent>,
    cancel_rx: watch::Receiver<bool>,
) -> Result<()> {
    let result = if matches!(config.harness, HarnessKind::Freehand | HarnessKind::BrowserAgent)
        && is_gemini_antigravity_oauth(&config)
    {
        external_cli::ExternalCliHarness::run(
            ExternalCliKind::Antigravity,
            prompt,
            config,
            engine,
            tx.clone(),
            cancel_rx,
        )
        .await
    } else {
        match config.harness.clone() {
            HarnessKind::Freehand | HarnessKind::Swarm(_) => {
                freehand::FreehandHarness::run(prompt, config, engine, tx.clone(), cancel_rx).await
            }
            HarnessKind::BrowserAgent => {
                browser::StructuredBrowserHarness::run(
                    prompt,
                    config,
                    engine,
                    tx.clone(),
                    cancel_rx,
                )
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
        }
    };

    if let Err(err) = result {
        let _ = tx.send(AgentEvent::Error(err.to_string()));
    }
    Ok(())
}

pub async fn run_agent(
    prompt: String,
    config: AgentRunConfig,
    engine: BrowserEngine,
    tx: mpsc::UnboundedSender<AgentEvent>,
    cancel_rx: watch::Receiver<bool>,
) -> Result<()> {
    match config.harness.clone() {
        HarnessKind::Swarm(swarm_cfg) => {
            let result =
                swarm::SwarmHarness::run(swarm_cfg, prompt, config, engine, tx.clone(), cancel_rx)
                    .await;
            if let Err(err) = result {
                let _ = tx.send(AgentEvent::Error(err.to_string()));
            }
            Ok(())
        }
        _ => run_leaf_agent(prompt, config, engine, tx, cancel_rx).await,
    }
}
