use std::time::Instant;

use anyhow::Result;
use chrono::Utc;
use serde_json::{Value, json};
use solar_engine::BrowserEngine;
use tokio::sync::{mpsc, watch};

use crate::feedback::FeedbackStore;
use crate::provider::create_provider_for_config;
use crate::types::{
    AgentEvent, AgentRunConfig, LlmMessage, MessageRole, ResourceMeter, ToolDefinition,
};

const BROWSER_AGENT_SYSTEM_PROMPT: &str = r#"You are Solar, an autonomous AI browser agent operating directly on the user's live Chromium tabs via Chrome DevTools Protocol.
Use the provided browser tools to navigate, inspect DOM and accessibility snapshots, click interactive elements, type text, scroll, and manage tabs.
Always ground your conclusions in observed page state and provide concise, actionable answers. Write your final answer for a human reader in clean Markdown with clear headings, well-spaced prose paragraphs, bold emphasis, and lists or tables where helpful — never output raw HTML tags."#;

pub struct StructuredBrowserHarness;

impl StructuredBrowserHarness {
    pub fn tool_definitions() -> Vec<ToolDefinition> {
        vec![
            ToolDefinition {
                name: "navigate".into(),
                description: "Navigate the active tab to a URL or search query.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": { "url": { "type": "string" } },
                    "required": ["url"]
                }),
            },
            ToolDefinition {
                name: "extract_page".into(),
                description: "Extract active tab title, URL, visible text, links, interactive elements, and accessibility summary.".into(),
                parameters: json!({ "type": "object", "properties": {} }),
            },
            ToolDefinition {
                name: "click_point".into(),
                description: "Click a point (x, y) inside the active tab viewport.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "x": { "type": "number" },
                        "y": { "type": "number" }
                    },
                    "required": ["x", "y"]
                }),
            },
            ToolDefinition {
                name: "type_text".into(),
                description: "Insert text into the currently focused element in the active tab.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": { "text": { "type": "string" } },
                    "required": ["text"]
                }),
            },
            ToolDefinition {
                name: "scroll".into(),
                description: "Scroll the active page vertically by delta_y pixels.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": { "delta_y": { "type": "number" } },
                    "required": ["delta_y"]
                }),
            },
            ToolDefinition {
                name: "list_tabs".into(),
                description: "List all open Solar tabs and their active/hibernated states.".into(),
                parameters: json!({ "type": "object", "properties": {} }),
            },
            ToolDefinition {
                name: "open_tab".into(),
                description: "Open a new browser tab at the given URL.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": { "url": { "type": "string" } },
                    "required": ["url"]
                }),
            },
            ToolDefinition {
                name: "eval_js".into(),
                description: "Evaluate a JavaScript expression inside the active tab and return JSON.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": { "expression": { "type": "string" } },
                    "required": ["expression"]
                }),
            },
        ]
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
        let provider = create_provider_for_config(&config);
        let tools = Self::tool_definitions();

        let mut initial_prompt = prompt;
        if config.include_active_tab_context
            && let Ok(Ok(ctx)) = tokio::time::timeout(
                std::time::Duration::from_secs(4),
                engine.extract_active_page_context(),
            )
            .await
        {
            initial_prompt = format!(
                "{initial_prompt}\n\n[Active Tab Context]\nTitle: {}\nURL: {}\nAX: {}\nExcerpt: {}",
                ctx.title,
                ctx.url,
                ctx.ax_summary,
                ctx.text_excerpt.chars().take(1200).collect::<String>()
            );
        }

        let mut messages = vec![LlmMessage {
            role: MessageRole::User,
            content: initial_prompt,
            tool_call_id: None,
            tool_calls: vec![],
        }];

        let system_prompt = if config.use_feedback_optimization
            && let Some(pref) = FeedbackStore::load_default().build_preference_guidance(4)
        {
            format!("{BROWSER_AGENT_SYSTEM_PROMPT}\n\n{pref}")
        } else {
            BROWSER_AGENT_SYSTEM_PROMPT.to_owned()
        };

        let mut emitted_final = false;
        for step in 1..=config.max_steps {
            if *cancel_rx.borrow() {
                let _ = tx.send(AgentEvent::Status {
                    message: "Browser agent cancelled".into(),
                });
                break;
            }

            meter.steps = step;
            meter.elapsed_ms = started.elapsed().as_millis() as u64;
            let _ = tx.send(AgentEvent::MeterUpdated(meter.clone()));

            let resp = tokio::select! {
                _ = cancel_rx.changed() => {
                    let _ = tx.send(AgentEvent::Status {
                        message: "Browser agent cancelled".into(),
                    });
                    break;
                }
                res = provider.complete(&config.model, &system_prompt, &messages, &tools) => res?,
            };

            meter.record_usage(resp.input_tokens, resp.output_tokens);
            meter.elapsed_ms = started.elapsed().as_millis() as u64;
            let _ = tx.send(AgentEvent::MeterUpdated(meter.clone()));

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
                let _ = tx.send(AgentEvent::ToolInvoked {
                    step,
                    name: tc.name.clone(),
                    input_preview: tc.arguments.to_string(),
                });

                let (output, ok) = execute_browser_tool(&engine, &tc.name, &tc.arguments).await;
                let _ = tx.send(AgentEvent::ToolCompleted {
                    step,
                    name: tc.name.clone(),
                    output_preview: output.chars().take(280).collect(),
                    ok,
                });

                messages.push(LlmMessage {
                    role: MessageRole::Tool,
                    content: output,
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

async fn wait_for_page_ready(engine: &BrowserEngine, dest: &str) {
    if dest == "solar://newtab" {
        return;
    }
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(4000);
    while tokio::time::Instant::now() < deadline {
        if let Ok(val) = engine
            .evaluate_js("({ href: location.href, ready: document.readyState })")
            .await
        {
            let href = val.get("href").and_then(Value::as_str).unwrap_or("");
            let ready = val.get("ready").and_then(Value::as_str).unwrap_or("");
            if !href.is_empty()
                && href != "about:blank"
                && matches!(ready, "interactive" | "complete")
            {
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    }
}

async fn execute_browser_tool(engine: &BrowserEngine, name: &str, args: &Value) -> (String, bool) {
    match name {
        "navigate" => {
            let url = args.get("url").and_then(Value::as_str).unwrap_or("");
            match engine.navigate_active(url).await {
                Ok(dest) => {
                    wait_for_page_ready(engine, &dest).await;
                    (format!("Navigated active tab to {dest}"), true)
                }
                Err(e) => (format!("Navigation error: {e}"), false),
            }
        }
        "extract_page" => match engine.extract_active_page_context().await {
            Ok(ctx) => (
                serde_json::to_string_pretty(&ctx).unwrap_or_else(|_| ctx.text_excerpt),
                true,
            ),
            Err(e) => (format!("Extract error: {e}"), false),
        },
        "click_point" => {
            let x = args.get("x").and_then(Value::as_f64).unwrap_or(0.0);
            let y = args.get("y").and_then(Value::as_f64).unwrap_or(0.0);
            match engine.click_point(x, y).await {
                Ok(()) => (format!("Clicked ({x:.0}, {y:.0})"), true),
                Err(e) => (format!("Click error: {e}"), false),
            }
        }
        "type_text" => {
            let text = args.get("text").and_then(Value::as_str).unwrap_or("");
            match engine.insert_text(text).await {
                Ok(()) => (format!("Inserted text ({} chars)", text.len()), true),
                Err(e) => (format!("Type error: {e}"), false),
            }
        }
        "scroll" => {
            let dy = args.get("delta_y").and_then(Value::as_f64).unwrap_or(400.0);
            match engine.dispatch_scroll(400.0, 400.0, 0.0, dy).await {
                Ok(()) => (format!("Scrolled vertically by {dy:.0}px"), true),
                Err(e) => (format!("Scroll error: {e}"), false),
            }
        }
        "list_tabs" => {
            let (tabs, active) = engine.tabs().await;
            let list: Vec<Value> = tabs
                .iter()
                .map(|t| {
                    json!({
                        "id": t.id.to_string(),
                        "title": t.title,
                        "url": t.url,
                        "active": Some(t.id) == active,
                        "lifecycle": format!("{:?}", t.lifecycle)
                    })
                })
                .collect();
            (serde_json::to_string_pretty(&list).unwrap_or_default(), true)
        }
        "open_tab" => {
            let url = args
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("solar://newtab");
            match engine.open_tab(url, true).await {
                Ok(tab) => {
                    wait_for_page_ready(engine, &tab.url).await;
                    (format!("Opened tab {} at {}", tab.id, tab.url), true)
                }
                Err(e) => (format!("Open tab error: {e}"), false),
            }
        }
        "eval_js" => {
            let expr = args.get("expression").and_then(Value::as_str).unwrap_or("");
            match engine.evaluate_js(expr).await {
                Ok(val) => (val.to_string(), true),
                Err(e) => (format!("JS eval error: {e}"), false),
            }
        }
        other => (format!("Unknown browser tool: {other}"), false),
    }
}
