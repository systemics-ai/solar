pub mod harness;
pub mod oauth;
pub mod provider;
pub mod types;
pub mod workflows;

pub use harness::freehand::{FREEHAND_SYSTEM_PROMPT, FreehandHarness};
pub use harness::run_agent;
pub use oauth::{
    OAuthLaunch, ProviderAuthRecord, ProviderAuthStore, ResolvedProviderAuth, generate_pkce_pair,
    resolve_provider_auth, resolve_provider_token, start_provider_auth,
};
pub use types::{
    AgentEvent, AgentRunConfig, CustomAgentStore, CustomCliAgent, ExternalCliKind,
    FreehandSandboxMode, HarnessKind, LlmMessage, LlmResponse, MessageRole, ProviderKind,
    ResourceMeter, ToolCall, ToolDefinition, enriched_shell_path, resolve_cli_binary,
    split_shell_args,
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

    #[test]
    fn custom_cli_agent_splits_args_and_persists() {
        let agent = CustomCliAgent::new(
            "My Echo Agent",
            "echo",
            r#"-n "URL={url}" -- {prompt}"#,
        );
        let args = agent.build_args(
            "hello world",
            "https://example.com",
            "ws://127.0.0.1:9222",
            "/tmp/ctx.json",
        );
        assert_eq!(
            args,
            vec!["-n", "URL=https://example.com", "--", "hello world"]
        );

        // When {prompt} is omitted, it is appended automatically
        let simple = CustomCliAgent::new("Simple", "claude", "--model sonnet -p");
        let args2 = simple.build_args("hi", "", "", "");
        assert_eq!(args2, vec!["--model", "sonnet", "-p", "hi"]);

        // Store persistence round-trip
        let dir = std::env::temp_dir().join(format!("solar-custom-agent-{}", uuid::Uuid::new_v4()));
        let path = dir.join("custom_agents.json");
        let mut store = CustomAgentStore::load_from(path.clone());
        let saved = store.add(agent);
        let reloaded = CustomAgentStore::load_from(path);
        assert_eq!(reloaded.agents().len(), 1);
        assert_eq!(reloaded.agents()[0].name, "My Echo Agent");
        assert!(store.remove(saved.id));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn custom_cli_harness_executes_and_returns_stdout() {
        let engine = BrowserEngine::new_uninitialized();
        let custom = CustomCliAgent::new("Echo Test", "/bin/echo", "SOLAR_CUSTOM:{url}:{prompt}");
        let config = AgentRunConfig {
            harness: HarnessKind::CustomCli(custom),
            include_active_tab_context: false,
            ..Default::default()
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (_cancel_tx, cancel_rx) = watch::channel(false);

        run_agent("ping".into(), config, engine, tx, cancel_rx)
            .await
            .unwrap();

        let mut reply = String::new();
        while let Ok(ev) = rx.try_recv() {
            match ev {
                AgentEvent::AssistantDelta { text } => reply.push_str(&text),
                AgentEvent::AssistantMessage { text, .. } => reply.push_str(&text),
                _ => {}
            }
        }
        assert!(reply.contains("SOLAR_CUSTOM:solar://newtab:ping"), "got: {reply}");
    }

    #[test]
    fn pkce_and_provider_auth_store_roundtrip() {
        let (verifier, challenge) = generate_pkce_pair();
        assert!(verifier.len() >= 43);
        assert!(challenge.len() == 43);
        assert_ne!(verifier, challenge);

        let dir = std::env::temp_dir().join(format!("solar-auth-{}", uuid::Uuid::new_v4()));
        let path = dir.join("provider_auth.json");
        let mut store = ProviderAuthStore::load_from(path.clone());
        store.save_token(
            ProviderKind::OpenRouter,
            "sk-or-test-123",
            "oauth_pkce",
            Some("Test".into()),
        );
        let reloaded = ProviderAuthStore::load_from(path);
        assert!(reloaded.is_connected(ProviderKind::OpenRouter));
        assert_eq!(
            reloaded.get(ProviderKind::OpenRouter).unwrap().access_token,
            "sk-or-test-123"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
