pub mod feedback;
pub mod harness;
pub mod oauth;
pub mod provider;
pub mod swarm;
pub mod types;
pub mod workflows;

pub use feedback::{DpoPair, FeedbackRating, FeedbackRecord, FeedbackStats, FeedbackStore};
pub use harness::external_cli::{StreamParseState, build_agy_model_args, parse_agy_stream_line};
pub use harness::freehand::{FREEHAND_SYSTEM_PROMPT, FreehandHarness};
pub use harness::{is_gemini_antigravity_oauth, run_agent};
pub use oauth::{
    OAuthLaunch, ProviderAuthRecord, ProviderAuthStore, ResolvedProviderAuth,
    discover_models_for_target, fetch_openai_compatible_models, generate_pkce_pair,
    parse_agy_models_output, parse_gemini_models_json, parse_ollama_tags_json,
    parse_openai_models_json, resolve_provider_auth, resolve_provider_token, start_provider_auth,
};
pub use provider::{create_provider, create_provider_for_config};
pub use swarm::{
    SwarmConfig, SwarmHierarchyMode, SwarmNodeStatus, SwarmProfileKind, SwarmProfileStore,
    SwarmRoleSpec, SwarmTier,
};
pub use types::{
    AgentEvent, AgentRunConfig, AgentSpeedProfile, CustomAgentStore, CustomCliAgent,
    CustomEndpointStore, CustomOpenAiEndpoint, DEFAULT_PROFILE_ID, DiscoveredModel,
    ExternalCliKind, FreehandSandboxMode, GUEST_PROFILE_ID, HarnessKind, LlmMessage, LlmResponse,
    MessageRole, ModelCatalogSource, ModelDiscoveryTarget, ModelSelection, ProviderKind,
    ResourceMeter, ToolCall, ToolDefinition, active_profile_data_dir, active_profile_id,
    enriched_shell_path, is_disallowed_model_id, profile_data_dir_for, resolve_cli_binary,
    resolve_solar_mcp_binary, sanitize_profile_id, set_active_profile_id, solar_root_data_dir,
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
        let simple = CustomCliAgent::new("Simple", "codex", "--model gpt-5.2 -p");
        let args2 = simple.build_args("hi", "", "", "");
        assert_eq!(args2, vec!["--model", "gpt-5.2", "-p", "hi"]);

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

    #[cfg(windows)]
    fn windows_test_echo_binary() -> String {
        static BIN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        BIN.get_or_init(|| {
            let dir =
                std::env::temp_dir().join(format!("solar-echo-bin-{}", std::process::id()));
            let _ = std::fs::create_dir_all(&dir);
            let src = dir.join("echo.rs");
            let exe = dir.join("solar_test_echo.exe");
            std::fs::write(
                &src,
                "fn main() { println!(\"{}\", std::env::args().skip(1).collect::<Vec<_>>().join(\" \")); }\n",
            )
            .expect("write echo.rs");
            let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
            let status = std::process::Command::new(rustc)
                .arg(&src)
                .arg("-o")
                .arg(&exe)
                .status()
                .expect("invoke rustc for test echo binary");
            assert!(status.success(), "rustc failed to compile test echo binary");
            exe.display().to_string()
        })
        .clone()
    }

    fn test_echo_agent(name: &str, suffix_args: &str) -> CustomCliAgent {
        #[cfg(unix)]
        {
            CustomCliAgent::new(name, "/bin/echo", suffix_args)
        }
        #[cfg(windows)]
        {
            CustomCliAgent::new(name, windows_test_echo_binary(), suffix_args)
        }
    }

    #[tokio::test]
    async fn custom_cli_harness_executes_and_returns_stdout() {
        let engine = BrowserEngine::new_uninitialized();
        let custom = test_echo_agent("Echo Test", "SOLAR_CUSTOM:{url}:{prompt}");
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

    #[tokio::test]
    async fn custom_openai_endpoint_persists_discovers_models_and_completes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        // Spin up a real local OpenAI-compatible mock server (/v1/models & /v1/chat/completions)
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = if req.starts_with("GET /v1/models") {
                    r#"{"object":"list","data":[{"id":"my-local-model"},{"id":"gpt-5.2"}]}"#
                } else {
                    assert!(
                        req.to_ascii_lowercase()
                            .contains("authorization: bearer sk-custom-test")
                    );
                    r#"{"id":"chatcmpl-1","choices":[{"message":{"role":"assistant","content":"CUSTOM_OPENAI_OK"}}],"usage":{"prompt_tokens":12,"completion_tokens":4}}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let base_url = format!("http://127.0.0.1:{port}/v1");
        let dir = std::env::temp_dir().join(format!("solar-ep-{}", uuid::Uuid::new_v4()));
        let mut store = CustomEndpointStore::load_from(dir.join("custom_endpoints.json"));
        let ep = store.add(CustomOpenAiEndpoint::new(
            "Local Test Server",
            &base_url,
            "my-local-model",
            "sk-custom-test",
        ));
        let reloaded = CustomEndpointStore::load_from(dir.join("custom_endpoints.json"));
        assert_eq!(reloaded.endpoints().len(), 1);
        assert_eq!(reloaded.endpoints()[0].base_url, base_url);

        // 1. Live GET /v1/models discovery
        let models = fetch_openai_compatible_models(&ep.base_url, ep.resolve_api_key().as_deref())
            .await
            .unwrap();
        assert_eq!(models, vec!["gpt-5.2", "my-local-model"]);

        // 2. Live POST /v1/chat/completions round-trip via create_provider_for_config
        let cfg = AgentRunConfig {
            provider: ProviderKind::CustomOpenAi,
            model: "my-local-model".into(),
            custom_endpoint: Some(ep),
            ..Default::default()
        };
        let provider = create_provider_for_config(&cfg);
        let reply = provider
            .complete(
                &cfg.model,
                "Be concise.",
                &[LlmMessage {
                    role: MessageRole::User,
                    content: "ping".into(),
                    tool_call_id: None,
                    tool_calls: vec![],
                }],
                &[],
            )
            .await
            .unwrap();
        assert_eq!(reply.text, "CUSTOM_OPENAI_OK");
        server.await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_agy_stream_json_events() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut meter = ResourceMeter::default();
        let mut state = StreamParseState::default();

        parse_agy_stream_line(
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"run_command","tool_info":{"parameters":{"CommandLine":"solar-mcp tabs"}}}}"#,
            &mut state,
            &mut meter,
            &tx,
        );
        parse_agy_stream_line(
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_name":"run_command","tool_info":{"output":"Command exited with code 0."}}}"#,
            &mut state,
            &mut meter,
            &tx,
        );
        parse_agy_stream_line(
            r#"{"event":"step_update","step_update":{"step_index":3,"state":"DONE","step_type":"agent_response","text_delta":"Found 1 tab.","usage":{"input_tokens":1200,"output_tokens":15}}}"#,
            &mut state,
            &mut meter,
            &tx,
        );
        assert_eq!(state.accumulated, "Found 1 tab.");
        assert_eq!(meter.steps, 1);
        assert_eq!(meter.input_tokens, 1200);
        assert_eq!(meter.output_tokens, 15);

        let mut saw_tool_start = false;
        let mut saw_tool_done = false;
        let mut saw_delta = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                AgentEvent::ToolInvoked { name, input_preview, .. } => {
                    saw_tool_start = name == "run_command" && input_preview.contains("solar-mcp tabs");
                }
                AgentEvent::ToolCompleted { ok, .. } => saw_tool_done = ok,
                AgentEvent::AssistantDelta { text } => saw_delta = text == "Found 1 tab.",
                _ => {}
            }
        }
        assert!(saw_tool_start && saw_tool_done && saw_delta);
    }

    #[test]
    fn swarm_profile_presets_and_store_roundtrip() {
        let presets = SwarmProfileKind::all_presets();
        assert_eq!(presets.len(), 5);
        for &p in presets {
            let cfg = SwarmConfig::for_profile(p, HarnessKind::Freehand);
            assert!(!cfg.enabled_workers().is_empty());
        }
        let dir = std::env::temp_dir().join(format!("solar-swarm-store-{}", uuid::Uuid::new_v4()));
        let path = dir.join("swarm_profiles.json");
        let mut store = SwarmProfileStore::load_from(path.clone());
        let saved = store.add(SwarmConfig::for_profile(
            SwarmProfileKind::ProductComparison,
            HarnessKind::Freehand,
        ));
        let reloaded = SwarmProfileStore::load_from(path);
        assert_eq!(reloaded.profiles().len(), 1);
        assert_eq!(reloaded.profiles()[0].profile, SwarmProfileKind::ProductComparison);
        assert!(store.remove(saved.id));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn swarm_harness_runs_hierarchical_workers_and_synthesizes() {
        let echo_cli = HarnessKind::CustomCli(test_echo_agent("Echo", "{prompt}"));
        let mut swarm_cfg = SwarmConfig::for_profile(SwarmProfileKind::Research, echo_cli.clone());
        swarm_cfg.hierarchy = SwarmHierarchyMode::ExecutiveManagersWorkers;
        swarm_cfg.require_verification_pass = true;
        swarm_cfg.coordinator_harness = Box::new(echo_cli.clone());
        swarm_cfg.worker_harness = Box::new(echo_cli);

        let engine = BrowserEngine::new_uninitialized();
        let cfg = AgentRunConfig {
            harness: HarnessKind::Swarm(swarm_cfg),
            include_active_tab_context: false,
            use_feedback_optimization: false,
            ..Default::default()
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (_cancel_tx, cancel_rx) = watch::channel(false);

        run_agent("Compare Bambu P1S vs P2S".into(), cfg, engine, tx, cancel_rx)
            .await
            .unwrap();

        let mut completed_nodes = std::collections::HashSet::new();
        let mut synth = String::new();
        let mut finished = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                AgentEvent::SwarmNodeUpdated { node_id, status: SwarmNodeStatus::Completed, .. } => {
                    completed_nodes.insert(node_id);
                }
                AgentEvent::AssistantDelta { text } => synth.push_str(&text),
                AgentEvent::Finished { .. } => finished = true,
                _ => {}
            }
        }
        assert!(finished);
        assert!(completed_nodes.contains("coordinator"));
        assert!(completed_nodes.contains("critic"));
        assert!(completed_nodes.contains("primary_sources"));
        assert!(synth.contains("Compare Bambu P1S vs P2S"));
    }

    #[test]
    fn feedback_store_logs_ratings_builds_dpo_pairs_and_guidance() {
        let dir = std::env::temp_dir().join(format!("solar-feedback-{}", uuid::Uuid::new_v4()));
        let mut store = FeedbackStore::load_from(dir.clone());
        let sess = uuid::Uuid::new_v4();

        let r1 = FeedbackRecord {
            id: uuid::Uuid::new_v4(),
            timestamp: chrono::Utc::now(),
            session_id: sess,
            turn_index: 0,
            prompt: "Find best 3D printer under 1000".into(),
            response: "I could not automate the browser.".into(),
            rating: FeedbackRating::Down,
            reason: Some("Didn't automate".into()),
            harness: "Antigravity CLI".into(),
            provider: "Local".into(),
            model: "gemini-4-carbon-low".into(),
            speed_profile: "Fast".into(),
            swarm_profile: None,
            active_url: "https://google.com".into(),
            tool_trace: vec![],
            elapsed_ms: 45000,
            total_tokens: 1000,
            steps: 1,
            estimated_cost_usd: 0.0,
        };
        assert!(store.record(r1).is_none());

        let r2 = FeedbackRecord {
            id: uuid::Uuid::new_v4(),
            timestamp: chrono::Utc::now(),
            session_id: sess,
            turn_index: 1,
            prompt: "Find   best 3D printer under 1000".into(),
            response: "Top pick: Bambu Lab P1S ($599). Opened Amazon tab.".into(),
            rating: FeedbackRating::Up,
            reason: None,
            harness: "Swarm · Product Comparison".into(),
            provider: "Local".into(),
            model: "gemini-4-carbon-low".into(),
            speed_profile: "Fast".into(),
            swarm_profile: Some("Product Comparison".into()),
            active_url: "https://amazon.com".into(),
            tool_trace: vec!["solar-mcp open".into()],
            elapsed_ms: 9200,
            total_tokens: 3400,
            steps: 4,
            estimated_cost_usd: 0.01,
        };
        let pair = store.record(r2).expect("Should auto-mint DPO pair");
        assert!(pair.chosen.contains("Bambu Lab P1S"));
        assert!(pair.rejected.contains("could not automate"));

        let stats = store.stats();
        assert_eq!(stats.up_count, 1);
        assert_eq!(stats.down_count, 1);
        assert_eq!(stats.dpo_pair_count, 1);

        let guidance = store.build_preference_guidance(4).unwrap();
        assert!(guidance.contains("Didn't automate"));

        let export_path = dir.join("export.jsonl");
        assert_eq!(store.export_dpo_dataset(&export_path).unwrap(), 1);
        let raw = std::fs::read_to_string(&export_path).unwrap();
        assert!(raw.contains("\"chosen\"") && raw.contains("\"rejected\""));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_discovery_parsers_filter_disallowed_and_utility_models() {
        let agy_raw = "\
Fetching available models...\n\
gemini-4-neon-high\tGemini Neon (High)\n\
gemini-4-carbon-low\tGemini Carbon (Low)\n\
claude-opus-5-5-high\tClaude Opus 5.5 (High)\n\
claude-sonnet-5-5-medium\tClaude Sonnet 5.5 (Medium)\n";
        let agy_models = parse_agy_models_output(agy_raw);
        assert_eq!(agy_models.len(), 2);
        assert_eq!(agy_models[0].id, "gemini-4-neon-high");
        assert_eq!(agy_models[0].label, "Gemini Neon (High)");
        assert_eq!(agy_models[0].source, ModelCatalogSource::CliDiscovery);
        assert!(agy_models.iter().all(|m| !is_disallowed_model_id(&m.id)));

        let gemini_json = serde_json::json!({
            "models": [
                { "name": "models/gemini-2.5-pro", "displayName": "Gemini 2.5 Pro", "supportedGenerationMethods": ["generateContent"] },
                { "name": "models/text-embedding-004", "displayName": "Text Embedding", "supportedGenerationMethods": ["embedContent"] },
                { "name": "models/anthropic-test", "displayName": "Blocked", "supportedGenerationMethods": ["generateContent"] }
            ]
        });
        let gemini_models = parse_gemini_models_json(&gemini_json);
        assert_eq!(gemini_models.len(), 1);
        assert_eq!(gemini_models[0].id, "gemini-2.5-pro");
        assert_eq!(gemini_models[0].label, "Gemini 2.5 Pro");

        let ollama_json = serde_json::json!({
            "models": [
                { "name": "qwen3:14b" },
                { "name": "llama3.2:latest" }
            ]
        });
        let ollama_models = parse_ollama_tags_json(&ollama_json);
        assert_eq!(ollama_models.len(), 2);
        assert_eq!(ollama_models[0].source, ModelCatalogSource::LocalRuntime);

        let openai_json = serde_json::json!({
            "data": [
                { "id": "openai/gpt-5.2", "name": "OpenAI GPT-5.2" },
                { "id": "text-embedding-3-large" },
                { "id": "anthropic/claude-sonnet-4.5", "name": "Blocked" }
            ]
        });
        let openai_models = parse_openai_models_json(&openai_json, ModelCatalogSource::LiveApi);
        assert_eq!(openai_models.len(), 1);
        assert_eq!(openai_models[0].id, "openai/gpt-5.2");
        assert_eq!(openai_models[0].label, "OpenAI GPT-5.2");
    }

    #[test]
    fn agy_model_args_avoid_conflicting_effort_flag() {
        assert_eq!(
            build_agy_model_args("gemini-4-neon-high", AgentSpeedProfile::Fast),
            vec!["--model", "gemini-4-neon-high"]
        );
        assert_eq!(
            build_agy_model_args("gemini-pro-orchestrator", AgentSpeedProfile::Fast),
            vec!["--model", "gemini-pro-orchestrator", "--effort", "low"]
        );
        assert_eq!(
            build_agy_model_args("solar-local-planner", AgentSpeedProfile::Fast),
            vec!["--model", "gemini-4-carbon-low"]
        );
    }

    #[test]
    fn oauth_debug_redacts_secrets_and_validates_csrf_state() {
        let rec = oauth::ProviderAuthRecord {
            provider: ProviderKind::OpenRouter,
            access_token: "secret-access-token".into(),
            auth_method: "oauth_pkce".into(),
            account_label: Some("acct".into()),
            refresh_token: Some("secret-refresh-token".into()),
            api_base_url: None,
            model_override: None,
            updated_at: chrono::Utc::now(),
        };
        let rec_dbg = format!("{rec:?}");
        assert!(rec_dbg.contains("[REDACTED]"));
        assert!(!rec_dbg.contains("secret-access-token"));
        assert!(!rec_dbg.contains("secret-refresh-token"));

        let res = oauth::ResolvedProviderAuth {
            token: "secret-resolved-token".into(),
            auth_method: "env".into(),
            api_base_url: None,
            model_override: None,
            account_label: None,
        };
        let res_dbg = format!("{res:?}");
        assert!(res_dbg.contains("[REDACTED]"));
        assert!(!res_dbg.contains("secret-resolved-token"));

        assert_eq!(
            oauth::extract_validated_oauth_code("/callback?code=abc123&state=ok", Some("ok"))
                .unwrap(),
            "abc123"
        );
        assert!(
            oauth::extract_validated_oauth_code("/callback?code=abc123&state=bad", Some("ok"))
                .is_err()
        );
        assert!(oauth::extract_validated_oauth_code("/callback?code=abc123", Some("ok")).is_err());
        assert_eq!(
            oauth::extract_validated_oauth_code("/callback?code=abc123", None).unwrap(),
            "abc123"
        );
    }

    #[test]
    fn gemini_contents_builder_preserves_function_calls_responses_and_thought_signatures() {
        let messages = vec![
            LlmMessage {
                role: MessageRole::System,
                content: "sys".into(),
                tool_call_id: None,
                tool_calls: vec![],
            },
            LlmMessage {
                role: MessageRole::User,
                content: "scrape this page".into(),
                tool_call_id: None,
                tool_calls: vec![],
            },
            LlmMessage {
                role: MessageRole::Assistant,
                content: String::new(),
                tool_call_id: None,
                tool_calls: vec![
                    ToolCall {
                        id: "c1".into(),
                        name: "bash".into(),
                        arguments: serde_json::json!({ "command": "ls" }),
                        thought_signature: Some("sig-123".into()),
                    },
                    ToolCall {
                        id: "c2".into(),
                        name: "bash".into(),
                        arguments: serde_json::json!({ "command": "pwd" }),
                        thought_signature: None,
                    },
                ],
            },
            LlmMessage {
                role: MessageRole::Tool,
                content: "file.txt".into(),
                tool_call_id: Some("c1".into()),
                tool_calls: vec![],
            },
            LlmMessage {
                role: MessageRole::Tool,
                content: "/tmp".into(),
                tool_call_id: Some("c2".into()),
                tool_calls: vec![],
            },
            LlmMessage {
                role: MessageRole::Assistant,
                content: "Done.".into(),
                tool_call_id: None,
                tool_calls: vec![],
            },
        ];

        let contents = provider::build_gemini_contents(&messages);
        assert_eq!(contents.len(), 4);
        assert_eq!(contents[0]["role"], "user");
        assert_eq!(contents[1]["role"], "model");
        let model_parts = contents[1]["parts"].as_array().unwrap();
        // Empty text part omitted when tool calls are present.
        assert_eq!(model_parts.len(), 2);
        assert_eq!(model_parts[0]["functionCall"]["name"], "bash");
        assert_eq!(model_parts[0]["thoughtSignature"], "sig-123");
        assert!(model_parts[1].get("thoughtSignature").is_none());

        // Consecutive Tool results grouped into one user turn with functionResponse parts.
        assert_eq!(contents[2]["role"], "user");
        let tool_parts = contents[2]["parts"].as_array().unwrap();
        assert_eq!(tool_parts.len(), 2);
        assert_eq!(tool_parts[0]["functionResponse"]["name"], "bash");
        assert_eq!(tool_parts[0]["functionResponse"]["response"]["output"], "file.txt");
        assert_eq!(tool_parts[1]["functionResponse"]["response"]["output"], "/tmp");

        assert_eq!(contents[3]["role"], "model");
        assert_eq!(contents[3]["parts"][0]["text"], "Done.");
    }

    #[test]
    fn gemini_model_normalization_maps_cli_slugs_for_rest_api() {
        let default_model = ProviderKind::Gemini.default_model();
        assert_eq!(
            provider::normalize_gemini_rest_model("", None),
            default_model
        );
        assert_eq!(
            provider::normalize_gemini_rest_model("solar-local-planner", None),
            default_model
        );
        assert_eq!(
            provider::normalize_gemini_rest_model("gemini-4-carbon-low", None),
            default_model
        );
        assert_eq!(
            provider::normalize_gemini_rest_model("gemini-pro-orchestrator", Some("gemini-2.5-pro")),
            "gemini-2.5-pro"
        );
        assert_eq!(
            provider::normalize_gemini_rest_model("gemini-2.5-flash", None),
            "gemini-2.5-flash"
        );
    }
}
