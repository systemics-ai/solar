use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use anyhow::Result;
use serde_json::Value;
use solar_engine::BrowserEngine;
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::feedback::FeedbackStore;
use crate::harness::run_leaf_agent;
use crate::swarm::{SwarmConfig, SwarmHierarchyMode, SwarmNodeStatus, SwarmRoleSpec, SwarmTier};
use crate::types::{AgentEvent, AgentRunConfig, ResourceMeter};

pub struct SwarmHarness;

impl SwarmHarness {
    pub async fn run(
        swarm_cfg: SwarmConfig,
        prompt: String,
        base_config: AgentRunConfig,
        engine: BrowserEngine,
        tx: mpsc::UnboundedSender<AgentEvent>,
        cancel_rx: watch::Receiver<bool>,
    ) -> Result<()> {
        let started = Instant::now();
        let mut total_meter = ResourceMeter::default();
        let coord_harness = SwarmConfig::sanitize_non_swarm(*swarm_cfg.coordinator_harness.clone());
        let worker_harness = SwarmConfig::sanitize_non_swarm(*swarm_cfg.worker_harness.clone());
        let workers: Vec<SwarmRoleSpec> = swarm_cfg
            .enabled_workers()
            .into_iter()
            .cloned()
            .collect();
        let needs_critic = swarm_cfg.needs_critic_pass();
        let critic_parent = if swarm_cfg.hierarchy == SwarmHierarchyMode::ParallelDebate {
            None
        } else {
            Some("coordinator".to_owned())
        };
        let worker_parent = if needs_critic && swarm_cfg.hierarchy == SwarmHierarchyMode::ExecutiveManagersWorkers {
            Some("critic".to_owned())
        } else {
            Some("coordinator".to_owned())
        };

        // Emit initial queued hierarchy tree immediately so the UI renders the full org chart.
        let _ = tx.send(AgentEvent::SwarmNodeUpdated {
            node_id: "coordinator".into(),
            parent_id: None,
            role: format!("{} Coordinator", swarm_cfg.profile.label()),
            tier: SwarmTier::Director,
            status: SwarmNodeStatus::Queued,
            summary: format!("{} · {}", swarm_cfg.hierarchy.label(), coord_harness.label()),
            elapsed_ms: 0,
        });
        if needs_critic {
            let role_name = if swarm_cfg.hierarchy == SwarmHierarchyMode::ParallelDebate {
                "Judge & Cross-Examiner"
            } else {
                "Lead QA & Critic"
            };
            let _ = tx.send(AgentEvent::SwarmNodeUpdated {
                node_id: "critic".into(),
                parent_id: critic_parent.clone(),
                role: role_name.into(),
                tier: if swarm_cfg.hierarchy == SwarmHierarchyMode::ExecutiveManagersWorkers {
                    SwarmTier::Lead
                } else {
                    SwarmTier::Critic
                },
                status: SwarmNodeStatus::Queued,
                summary: "Waiting for worker reports".into(),
                elapsed_ms: 0,
            });
        }
        for w in &workers {
            let _ = tx.send(AgentEvent::SwarmNodeUpdated {
                node_id: w.id.clone(),
                parent_id: worker_parent.clone(),
                role: w.name.clone(),
                tier: SwarmTier::Worker,
                status: SwarmNodeStatus::Queued,
                summary: if swarm_cfg.enable_browser_automation && w.browser_access {
                    "Browser-enabled worker".into()
                } else {
                    "Research worker".into()
                },
                elapsed_ms: 0,
            });
        }

        let preference_block = if base_config.use_feedback_optimization {
            FeedbackStore::load_default().build_preference_guidance(4)
        } else {
            None
        };

        let active_ctx_line = if base_config.include_active_tab_context
            && let Ok(Ok(ctx)) = tokio::time::timeout(
                std::time::Duration::from_secs(4),
                engine.extract_active_page_context(),
            )
            .await
        {
            format!("Active tab: {} ({})", ctx.title, ctx.url)
        } else {
            "Active tab: none".into()
        };

        // Phase 1: Coordinator planning / decomposition (skipped in ParallelDebate mode)
        let mut role_assignments: HashMap<String, String> = HashMap::new();
        if swarm_cfg.hierarchy != SwarmHierarchyMode::ParallelDebate && !workers.is_empty() {
            if *cancel_rx.borrow() {
                return finish_cancelled(&tx, &mut total_meter, started);
            }
            let plan_started = Instant::now();
            let _ = tx.send(AgentEvent::SwarmNodeUpdated {
                node_id: "coordinator".into(),
                parent_id: None,
                role: format!("{} Coordinator", swarm_cfg.profile.label()),
                tier: SwarmTier::Director,
                status: SwarmNodeStatus::Running,
                summary: "Decomposing goal across specialist workers…".into(),
                elapsed_ms: 0,
            });
            let role_list = workers
                .iter()
                .map(|w| format!("- `{}` ({}): {}", w.id, w.name, w.mission))
                .collect::<Vec<_>>()
                .join("\n");
            let plan_prompt = format!(
                "You are the Director of a hierarchical Solar browser swarm ({}).\n\
                 Goal: {prompt}\n{active_ctx_line}\n\n\
                 Specialist workers:\n{role_list}\n\n\
                 Respond ONLY with compact JSON mapping each worker id to one crisp task brief:\n\
                 {{\"tasks\": {{\"<role_id>\": \"<specific assignment>\"}}}}\n\
                 Keep each brief under 35 words. Do not execute browser actions in this planning step.",
                swarm_cfg.name
            );
            let plan_cfg = AgentRunConfig {
                session_id: Uuid::new_v4(),
                harness: coord_harness.clone(),
                provider: base_config.provider,
                model: base_config.model.clone(),
                custom_endpoint: base_config.custom_endpoint.clone(),
                include_active_tab_context: false,
                include_all_tabs: false,
                max_steps: 2,
                freehand_sandbox: base_config.freehand_sandbox.clone(),
                speed_profile: swarm_cfg.coordinator_speed,
                use_feedback_optimization: false,
            };
            let (plan_out, plan_meter, ok) = run_sub_agent(
                "Plan".into(),
                plan_prompt,
                plan_cfg,
                engine.clone(),
                tx.clone(),
                cancel_rx.clone(),
                false,
            )
            .await;
            merge_meter(&mut total_meter, &plan_meter);
            role_assignments = parse_plan_tasks(&plan_out);
            let plan_summary = if ok && !role_assignments.is_empty() {
                format!("Assigned {} specialist briefs", role_assignments.len())
            } else {
                "Using default role briefs".into()
            };
            let _ = tx.send(AgentEvent::SwarmNodeUpdated {
                node_id: "coordinator".into(),
                parent_id: None,
                role: format!("{} Coordinator", swarm_cfg.profile.label()),
                tier: SwarmTier::Director,
                status: SwarmNodeStatus::Queued,
                summary: plan_summary,
                elapsed_ms: plan_started.elapsed().as_millis() as u64,
            });
        }

        // Phase 2: Parallel Specialist Workers bounded by max_parallel_workers
        let sem = Arc::new(Semaphore::new(swarm_cfg.clamped_parallelism()));
        let mut join_set = JoinSet::new();

        for w in workers.clone() {
            let permit_sem = Arc::clone(&sem);
            let eng = engine.clone();
            let sub_tx = tx.clone();
            let sub_cancel = cancel_rx.clone();
            let w_harness = worker_harness.clone();
            let w_parent = worker_parent.clone();
            let w_speed = swarm_cfg.worker_speed;
            let pref = preference_block.clone();
            let goal = prompt.clone();
            let ctx_line = active_ctx_line.clone();
            let allow_browser = swarm_cfg.enable_browser_automation && w.browser_access;
            let assigned = role_assignments
                .get(&w.id)
                .cloned()
                .unwrap_or_else(|| format!("{} Apply this lens to: {}", w.mission, goal));

            let worker_cfg = AgentRunConfig {
                session_id: Uuid::new_v4(),
                harness: w_harness,
                provider: base_config.provider,
                model: base_config.model.clone(),
                custom_endpoint: base_config.custom_endpoint.clone(),
                include_active_tab_context: allow_browser && base_config.include_active_tab_context,
                include_all_tabs: false,
                max_steps: base_config.max_steps.min(8),
                freehand_sandbox: base_config.freehand_sandbox.clone(),
                speed_profile: w_speed,
                use_feedback_optimization: false,
            };

            join_set.spawn(async move {
                let Ok(_permit) = permit_sem.acquire_owned().await else {
                    return (w.id, w.name, String::new(), ResourceMeter::default(), false, true, 0);
                };
                if *sub_cancel.borrow() {
                    let _ = sub_tx.send(AgentEvent::SwarmNodeUpdated {
                        node_id: w.id.clone(),
                        parent_id: w_parent,
                        role: w.name.clone(),
                        tier: SwarmTier::Worker,
                        status: SwarmNodeStatus::Cancelled,
                        summary: "Cancelled".into(),
                        elapsed_ms: 0,
                    });
                    return (w.id, w.name, String::new(), ResourceMeter::default(), false, true, 0);
                }

                let w_started = Instant::now();
                let _ = sub_tx.send(AgentEvent::SwarmNodeUpdated {
                    node_id: w.id.clone(),
                    parent_id: w_parent.clone(),
                    role: w.name.clone(),
                    tier: SwarmTier::Worker,
                    status: SwarmNodeStatus::Running,
                    summary: short_line(&assigned, 64),
                    elapsed_ms: 0,
                });

                let browser_rule = if allow_browser {
                    "Browser Rule: You have live Solar browser access. If you navigate, open a NEW tab (`solar-mcp open <url>`) so you never clobber sibling workers' tabs."
                } else {
                    "Browser Rule: Do NOT navigate, click, or modify Solar browser tabs. Focus purely on fast research, analysis, and verification."
                };
                let pref_section = pref
                    .as_deref()
                    .map(|p| format!("\n\n{p}"))
                    .unwrap_or_default();
                let w_prompt = format!(
                    "Role: {} (Specialist Worker)\nMission: {}\n\
                     Overall Goal: {goal}\nYour Task: {assigned}\n{ctx_line}\n\
                     {browser_rule}\n\
                     Return concise, evidence-backed bullet findings with concrete numbers/URLs (max 220 words).{pref_section}",
                    w.name, w.mission
                );

                let (text, meter, ok) = run_sub_agent(
                    w.name.clone(),
                    w_prompt,
                    worker_cfg,
                    eng,
                    sub_tx.clone(),
                    sub_cancel.clone(),
                    true,
                )
                .await;
                let elapsed_ms = w_started.elapsed().as_millis() as u64;
                let cancelled = *sub_cancel.borrow();
                let status = if cancelled {
                    SwarmNodeStatus::Cancelled
                } else if ok {
                    SwarmNodeStatus::Completed
                } else {
                    SwarmNodeStatus::Failed
                };
                let _ = sub_tx.send(AgentEvent::SwarmNodeUpdated {
                    node_id: w.id.clone(),
                    parent_id: w_parent,
                    role: w.name.clone(),
                    tier: SwarmTier::Worker,
                    status,
                    summary: if text.trim().is_empty() {
                        status.label().into()
                    } else {
                        short_line(&text, 72)
                    },
                    elapsed_ms,
                });
                (w.id, w.name, text, meter, ok, cancelled, elapsed_ms)
            });
        }

        let mut worker_reports: Vec<(String, String, bool)> = Vec::new();
        while let Some(res) = join_set.join_next().await {
            if let Ok((_id, name, text, meter, ok, _cancelled, _ms)) = res {
                merge_meter(&mut total_meter, &meter);
                worker_reports.push((name, text, ok));
            }
        }
        total_meter.elapsed_ms = started.elapsed().as_millis() as u64;
        let _ = tx.send(AgentEvent::MeterUpdated(total_meter.clone()));

        if *cancel_rx.borrow() {
            return finish_cancelled(&tx, &mut total_meter, started);
        }

        let compiled_reports = worker_reports
            .iter()
            .map(|(name, text, ok)| {
                let state = if *ok { "OK" } else { "FAILED" };
                let body = if text.trim().is_empty() {
                    "(no output)"
                } else {
                    text.trim()
                };
                format!("### {name} [{state}]\n{body}")
            })
            .collect::<Vec<_>>()
            .join("\n\n");

        // Phase 3: Hierarchical Verification / Critic Tier
        let mut critic_report = String::new();
        if needs_critic {
            let c_started = Instant::now();
            let role_name = if swarm_cfg.hierarchy == SwarmHierarchyMode::ParallelDebate {
                "Judge & Cross-Examiner"
            } else {
                "Lead QA & Critic"
            };
            let tier = if swarm_cfg.hierarchy == SwarmHierarchyMode::ExecutiveManagersWorkers {
                SwarmTier::Lead
            } else {
                SwarmTier::Critic
            };
            let _ = tx.send(AgentEvent::SwarmNodeUpdated {
                node_id: "critic".into(),
                parent_id: critic_parent.clone(),
                role: role_name.into(),
                tier,
                status: SwarmNodeStatus::Running,
                summary: "Auditing contradictions, evidence & missing items…".into(),
                elapsed_ms: 0,
            });
            let c_prompt = format!(
                "You are the {role_name} in a hierarchical agent swarm.\n\
                 Original Goal: {prompt}\n\nWorker Reports:\n{compiled_reports}\n\n\
                 Review concisely (max 160 words): flag contradictions, missing prices/specs/sources, \
                 unverified browser actions, and pick the strongest recommendation."
            );
            let critic_cfg = AgentRunConfig {
                session_id: Uuid::new_v4(),
                harness: coord_harness.clone(),
                provider: base_config.provider,
                model: base_config.model.clone(),
                custom_endpoint: base_config.custom_endpoint.clone(),
                include_active_tab_context: false,
                include_all_tabs: false,
                max_steps: 2,
                freehand_sandbox: base_config.freehand_sandbox.clone(),
                speed_profile: swarm_cfg.worker_speed,
                use_feedback_optimization: false,
            };
            let (out, c_meter, ok) = run_sub_agent(
                role_name.into(),
                c_prompt,
                critic_cfg,
                engine.clone(),
                tx.clone(),
                cancel_rx.clone(),
                false,
            )
            .await;
            merge_meter(&mut total_meter, &c_meter);
            critic_report = out;
            let _ = tx.send(AgentEvent::SwarmNodeUpdated {
                node_id: "critic".into(),
                parent_id: critic_parent,
                role: role_name.into(),
                tier,
                status: if ok {
                    SwarmNodeStatus::Completed
                } else {
                    SwarmNodeStatus::Failed
                },
                summary: short_line(&critic_report, 72),
                elapsed_ms: c_started.elapsed().as_millis() as u64,
            });
        }

        if *cancel_rx.borrow() {
            return finish_cancelled(&tx, &mut total_meter, started);
        }

        // Phase 4: Director Final Synthesis (streams directly into chat bubble)
        let s_started = Instant::now();
        let _ = tx.send(AgentEvent::SwarmNodeUpdated {
            node_id: "coordinator".into(),
            parent_id: None,
            role: format!("{} Coordinator", swarm_cfg.profile.label()),
            tier: SwarmTier::Director,
            status: SwarmNodeStatus::Running,
            summary: "Synthesizing final executive answer…".into(),
            elapsed_ms: 0,
        });
        let critic_section = if critic_report.trim().is_empty() {
            String::new()
        } else {
            format!("\n\n### QA / Critic Review\n{}", critic_report.trim())
        };
        let pref_section = preference_block
            .as_deref()
            .map(|p| format!("\n\n{p}"))
            .unwrap_or_default();
        let synth_prompt = format!(
            "You are the Director synthesizing a multi-agent swarm ({} · {}).\n\
             User Goal: {prompt}\n\n\
             Specialist Worker Findings:\n{compiled_reports}{critic_section}{pref_section}\n\n\
             Produce the final, decision-ready answer. Be clear, structured, and concrete: \
             lead with the recommendation, summarize key tradeoffs/evidence in tight bullets or table, \
             and note any live browser actions taken. \
             Write your final answer for a human reader in clean Markdown with clear headings, well-spaced prose paragraphs, bold emphasis, and lists or tables where helpful — never output raw HTML tags.",
            swarm_cfg.name,
            swarm_cfg.hierarchy.label()
        );
        let synth_cfg = AgentRunConfig {
            session_id: Uuid::new_v4(),
            harness: coord_harness,
            provider: base_config.provider,
            model: base_config.model.clone(),
            custom_endpoint: base_config.custom_endpoint.clone(),
            include_active_tab_context: false,
            include_all_tabs: false,
            max_steps: 2,
            freehand_sandbox: base_config.freehand_sandbox.clone(),
            speed_profile: swarm_cfg.coordinator_speed,
            use_feedback_optimization: false,
        };
        let (final_text, synth_meter, synth_ok) = run_sub_agent_streaming(
            synth_prompt,
            synth_cfg,
            engine,
            tx.clone(),
            cancel_rx,
        )
        .await;
        merge_meter(&mut total_meter, &synth_meter);
        total_meter.elapsed_ms = started.elapsed().as_millis() as u64;

        let _ = tx.send(AgentEvent::SwarmNodeUpdated {
            node_id: "coordinator".into(),
            parent_id: None,
            role: format!("{} Coordinator", swarm_cfg.profile.label()),
            tier: SwarmTier::Director,
            status: if synth_ok {
                SwarmNodeStatus::Completed
            } else {
                SwarmNodeStatus::Failed
            },
            summary: if final_text.trim().is_empty() {
                "Synthesis finished".into()
            } else {
                short_line(&final_text, 72)
            },
            elapsed_ms: s_started.elapsed().as_millis() as u64,
        });
        let _ = tx.send(AgentEvent::MeterUpdated(total_meter.clone()));
        let _ = tx.send(AgentEvent::Finished { meter: total_meter });
        Ok(())
    }
}

async fn run_sub_agent(
    role_prefix: String,
    prompt: String,
    config: AgentRunConfig,
    engine: BrowserEngine,
    parent_tx: mpsc::UnboundedSender<AgentEvent>,
    cancel_rx: watch::Receiver<bool>,
    forward_tools: bool,
) -> (String, ResourceMeter, bool) {
    let (sub_tx, mut sub_rx) = mpsc::unbounded_channel();
    let handle = tokio::spawn(async move {
        let _ = run_leaf_agent(prompt, config, engine, sub_tx, cancel_rx).await;
    });
    let mut text = String::new();
    let mut meter = ResourceMeter::default();
    let mut ok = true;
    while let Some(ev) = sub_rx.recv().await {
        match ev {
            AgentEvent::AssistantDelta { text: d } => text.push_str(&d),
            AgentEvent::AssistantMessage { text: m, .. } => {
                if !m.is_empty() {
                    text = m;
                }
            }
            AgentEvent::ToolInvoked {
                step,
                name,
                input_preview,
            } if forward_tools => {
                let _ = parent_tx.send(AgentEvent::ToolInvoked {
                    step,
                    name: format!("[{role_prefix}] {name}"),
                    input_preview,
                });
            }
            AgentEvent::ToolCompleted {
                step,
                name,
                output_preview,
                ok: t_ok,
            } if forward_tools => {
                let _ = parent_tx.send(AgentEvent::ToolCompleted {
                    step,
                    name: format!("[{role_prefix}] {name}"),
                    output_preview,
                    ok: t_ok,
                });
            }
            AgentEvent::MeterUpdated(m) => meter = m,
            AgentEvent::Finished { meter: m } => meter = m,
            AgentEvent::Error(err) => {
                ok = false;
                if text.is_empty() {
                    text = err;
                }
            }
            _ => {}
        }
    }
    let _ = handle.await;
    (text.trim().to_owned(), meter, ok)
}

async fn run_sub_agent_streaming(
    prompt: String,
    config: AgentRunConfig,
    engine: BrowserEngine,
    parent_tx: mpsc::UnboundedSender<AgentEvent>,
    cancel_rx: watch::Receiver<bool>,
) -> (String, ResourceMeter, bool) {
    let (sub_tx, mut sub_rx) = mpsc::unbounded_channel();
    let handle = tokio::spawn(async move {
        let _ = run_leaf_agent(prompt, config, engine, sub_tx, cancel_rx).await;
    });
    let mut text = String::new();
    let mut meter = ResourceMeter::default();
    let mut ok = true;
    while let Some(ev) = sub_rx.recv().await {
        match ev {
            AgentEvent::AssistantDelta { text: d } => {
                text.push_str(&d);
                let _ = parent_tx.send(AgentEvent::AssistantDelta { text: d });
            }
            AgentEvent::AssistantMessage { text: m, .. } => {
                if !m.is_empty() {
                    text = m.clone();
                    let _ = parent_tx.send(AgentEvent::AssistantDelta { text: m });
                }
            }
            AgentEvent::MeterUpdated(m) => meter = m,
            AgentEvent::Finished { meter: m } => meter = m,
            AgentEvent::Error(err) => {
                ok = false;
                let _ = parent_tx.send(AgentEvent::Error(err));
            }
            _ => {}
        }
    }
    let _ = handle.await;
    (text.trim().to_owned(), meter, ok)
}

fn parse_plan_tasks(raw: &str) -> HashMap<String, String> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .and_then(|s| s.strip_suffix("```"))
        .map(str::trim)
        .unwrap_or(trimmed);

    let json_slice = match (stripped.find('{'), stripped.rfind('}')) {
        (Some(start), Some(end)) if end > start => &stripped[start..=end],
        _ => return HashMap::new(),
    };
    let Ok(val) = serde_json::from_str::<Value>(json_slice) else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    if let Some(tasks) = val.get("tasks").and_then(Value::as_object) {
        for (k, v) in tasks {
            if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                out.insert(k.clone(), s.to_owned());
            }
        }
    }
    out
}

fn merge_meter(total: &mut ResourceMeter, sub: &ResourceMeter) {
    total.steps += sub.steps;
    total.record_usage(sub.input_tokens, sub.output_tokens);
}

fn finish_cancelled(
    tx: &mpsc::UnboundedSender<AgentEvent>,
    meter: &mut ResourceMeter,
    started: Instant,
) -> Result<()> {
    meter.elapsed_ms = started.elapsed().as_millis() as u64;
    let _ = tx.send(AgentEvent::Status {
        message: "Swarm run cancelled".into(),
    });
    let _ = tx.send(AgentEvent::Finished {
        meter: meter.clone(),
    });
    Ok(())
}

fn short_line(s: &str, max_chars: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max_chars {
        flat
    } else {
        let mut out: String = flat.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}
