pub mod harness;
pub mod provider;
pub mod types;
pub mod workflows;

pub use harness::freehand::{FREEHAND_SYSTEM_PROMPT, FreehandHarness};
pub use harness::run_agent;
pub use types::{
    AgentEvent, AgentRunConfig, ExternalCliKind, FreehandSandboxMode, HarnessKind, LlmMessage,
    LlmResponse, MessageRole, ProviderKind, ResourceMeter, ToolCall, ToolDefinition,
};
pub use workflows::{WorkflowPreset, builtin_workflows};

#[cfg(test)]
mod tests {
    use super::*;
    use solar_engine::BrowserEngine;
    use tokio::sync::{mpsc, watch};

    #[test]
    fn formats_freehand_resource_meter() {
        let mut meter = ResourceMeter {
            elapsed_ms: 1450,
            steps: 3,
            ..Default::default()
        };
        meter.record_usage(1000, 240);
        let line = meter.format_meter_line();
        assert!(line.contains("elapsed=1.4s") || line.contains("elapsed=1.5s"));
        assert!(line.contains("tokens=1240/200000"));
        assert!(line.contains("steps=3"));
    }

    #[tokio::test]
    async fn freehand_harness_writes_transcript_and_runs_local_bash() {
        let engine = BrowserEngine::new_uninitialized();
        let config = AgentRunConfig {
            harness: HarnessKind::Freehand,
            provider: ProviderKind::BuiltInLocal,
            model: ProviderKind::BuiltInLocal.default_model().to_owned(),
            max_steps: 4,
            ..Default::default()
        };
        let session_id = config.session_id;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (_cancel_tx, cancel_rx) = watch::channel(false);

        run_agent(
            "Inspect the workspace and browser context".into(),
            config,
            engine,
            tx,
            cancel_rx,
        )
        .await
        .unwrap();

        let mut saw_tool = false;
        let mut saw_assistant = false;
        let mut saw_finished = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                AgentEvent::ToolCompleted { name, ok, .. } if name == "bash" && ok => {
                    saw_tool = true;
                }
                AgentEvent::AssistantMessage { text, .. } if !text.is_empty() => {
                    saw_assistant = true;
                }
                AgentEvent::Finished { .. } => saw_finished = true,
                _ => {}
            }
        }

        assert!(saw_tool, "Expected Freehand bash tool execution");
        assert!(saw_assistant, "Expected final assistant response");
        assert!(saw_finished, "Expected Finished event");

        let transcript = FreehandHarness::session_directory(session_id).join("transcript.jsonl");
        assert!(transcript.exists(), "Expected editable transcript.jsonl");
        let _ = std::fs::remove_dir_all(FreehandHarness::session_directory(session_id));
    }
}
