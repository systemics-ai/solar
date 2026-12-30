use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::types::{AgentSpeedProfile, HarnessKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SwarmProfileKind {
    Research,
    ProductComparison,
    SolutionLandscape,
    BrowserOps,
    CompetitiveIntel,
    Custom,
}

impl SwarmProfileKind {
    pub fn all_presets() -> &'static [SwarmProfileKind] {
        &[
            Self::Research,
            Self::ProductComparison,
            Self::SolutionLandscape,
            Self::BrowserOps,
            Self::CompetitiveIntel,
        ]
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Research => "Deep Research",
            Self::ProductComparison => "Product Comparison",
            Self::SolutionLandscape => "Solution Landscape",
            Self::BrowserOps => "Browser Ops Squad",
            Self::CompetitiveIntel => "Competitive Intel",
            Self::Custom => "Custom Swarm",
        }
    }

    pub fn subtitle(&self) -> &'static str {
        match self {
            Self::Research => "Primary sources, technical synthesis & fact-checking",
            Self::ProductComparison => "Specs, live pricing, reviews & store cart execution",
            Self::SolutionLandscape => "Incumbents, OSS alternatives, TCO & architecture fit",
            Self::BrowserOps => "DOM scout, action executor & QA state verifier",
            Self::CompetitiveIntel => "Positioning, pricing/GTM & customer gap analysis",
            Self::Custom => "User-configured multi-agent hierarchy",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SwarmHierarchyMode {
    /// 2-tier: Director decomposes -> parallel Workers execute -> Director synthesizes.
    DirectorWorkers,
    /// 3-tier: Director decomposes -> parallel Workers execute -> Lead/Critic verifies -> Director synthesizes.
    ExecutiveManagersWorkers,
    /// Parallel workers research independently -> Judge/Critic cross-examines & synthesizes verdict.
    ParallelDebate,
}

impl SwarmHierarchyMode {
    pub fn all() -> &'static [SwarmHierarchyMode] {
        &[
            Self::DirectorWorkers,
            Self::ExecutiveManagersWorkers,
            Self::ParallelDebate,
        ]
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::DirectorWorkers => "Director → Workers",
            Self::ExecutiveManagersWorkers => "Director → Lead → Workers",
            Self::ParallelDebate => "Parallel + Judge",
        }
    }

    pub fn short_description(&self) -> &'static str {
        match self {
            Self::DirectorWorkers => "2-tier fast delegation and synthesis",
            Self::ExecutiveManagersWorkers => "3-tier with verification lead before final synthesis",
            Self::ParallelDebate => "Independent worker passes reconciled by a judge",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SwarmTier {
    Director,
    Lead,
    Worker,
    Critic,
}

impl SwarmTier {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Director => "Director",
            Self::Lead => "Lead",
            Self::Worker => "Worker",
            Self::Critic => "Critic",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SwarmNodeStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl SwarmNodeStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Running => "Running",
            Self::Completed => "Done",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmRoleSpec {
    pub id: String,
    pub name: String,
    pub tier: SwarmTier,
    pub mission: String,
    pub browser_access: bool,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmConfig {
    pub id: Uuid,
    pub name: String,
    pub profile: SwarmProfileKind,
    pub hierarchy: SwarmHierarchyMode,
    pub coordinator_harness: Box<HarnessKind>,
    pub worker_harness: Box<HarnessKind>,
    #[serde(default = "default_balanced")]
    pub coordinator_speed: AgentSpeedProfile,
    #[serde(default)]
    pub worker_speed: AgentSpeedProfile,
    pub max_parallel_workers: usize,
    pub enable_browser_automation: bool,
    pub require_verification_pass: bool,
    pub workers: Vec<SwarmRoleSpec>,
}

fn default_balanced() -> AgentSpeedProfile {
    AgentSpeedProfile::Balanced
}

impl SwarmConfig {
    pub fn sanitize_non_swarm(harness: HarnessKind) -> HarnessKind {
        match harness {
            HarnessKind::Swarm(_) => HarnessKind::Freehand,
            other => other,
        }
    }

    pub fn for_profile(profile: SwarmProfileKind, default_harness: HarnessKind) -> Self {
        let base_harness = Self::sanitize_non_swarm(default_harness);
        let (hierarchy, max_parallel, browser_on, verify_on, workers) = match profile {
            SwarmProfileKind::Research => (
                SwarmHierarchyMode::DirectorWorkers,
                3,
                false,
                false,
                vec![
                    SwarmRoleSpec {
                        id: "primary_sources".into(),
                        name: "Primary Sources Scout".into(),
                        tier: SwarmTier::Worker,
                        mission: "Find authoritative primary sources, official docs, papers, and concrete citations.".into(),
                        browser_access: false,
                        enabled: true,
                    },
                    SwarmRoleSpec {
                        id: "tech_analyst".into(),
                        name: "Technical Analyst".into(),
                        tier: SwarmTier::Worker,
                        mission: "Synthesize mechanisms, tradeoffs, quantitative data, and key implications.".into(),
                        browser_access: false,
                        enabled: true,
                    },
                    SwarmRoleSpec {
                        id: "fact_checker".into(),
                        name: "Fact-Check & Counterarguments".into(),
                        tier: SwarmTier::Worker,
                        mission: "Verify claims, surface edge cases, limitations, and credible dissenting views.".into(),
                        browser_access: false,
                        enabled: true,
                    },
                ],
            ),
            SwarmProfileKind::ProductComparison => (
                SwarmHierarchyMode::ExecutiveManagersWorkers,
                4,
                true,
                true,
                vec![
                    SwarmRoleSpec {
                        id: "specs".into(),
                        name: "Specs & Benchmarks".into(),
                        tier: SwarmTier::Worker,
                        mission: "Compare core technical specs, performance benchmarks, and standout features.".into(),
                        browser_access: false,
                        enabled: true,
                    },
                    SwarmRoleSpec {
                        id: "pricing".into(),
                        name: "Pricing & Availability".into(),
                        tier: SwarmTier::Worker,
                        mission: "Verify live prices, discounts, stock, and variants using Solar browser tabs.".into(),
                        browser_access: true,
                        enabled: true,
                    },
                    SwarmRoleSpec {
                        id: "reviews".into(),
                        name: "Reviews & Reliability".into(),
                        tier: SwarmTier::Worker,
                        mission: "Audit real user reviews, known defects, warranty, and long-term reliability.".into(),
                        browser_access: false,
                        enabled: true,
                    },
                    SwarmRoleSpec {
                        id: "cart_action".into(),
                        name: "Cart & Store Action".into(),
                        tier: SwarmTier::Worker,
                        mission: "Open top-pick store pages in new Solar tabs and prepare cart actions if requested.".into(),
                        browser_access: true,
                        enabled: true,
                    },
                ],
            ),
            SwarmProfileKind::SolutionLandscape => (
                SwarmHierarchyMode::ExecutiveManagersWorkers,
                4,
                false,
                true,
                vec![
                    SwarmRoleSpec {
                        id: "incumbents".into(),
                        name: "Market Leaders & Incumbents".into(),
                        tier: SwarmTier::Worker,
                        mission: "Map established market leaders, enterprise adoption, and strengths/weaknesses.".into(),
                        browser_access: false,
                        enabled: true,
                    },
                    SwarmRoleSpec {
                        id: "oss_emerging".into(),
                        name: "Open-Source & Emerging".into(),
                        tier: SwarmTier::Worker,
                        mission: "Evaluate open-source challengers, developer momentum, and modern architectures.".into(),
                        browser_access: false,
                        enabled: true,
                    },
                    SwarmRoleSpec {
                        id: "pricing_tco".into(),
                        name: "Pricing, TCO & Lock-in".into(),
                        tier: SwarmTier::Worker,
                        mission: "Break down licensing, usage pricing, hidden operational cost, and exit risk.".into(),
                        browser_access: false,
                        enabled: true,
                    },
                    SwarmRoleSpec {
                        id: "arch_fit".into(),
                        name: "Architecture & Integration Fit".into(),
                        tier: SwarmTier::Worker,
                        mission: "Assess APIs, security posture, latency, deployment model, and migration effort.".into(),
                        browser_access: false,
                        enabled: true,
                    },
                ],
            ),
            SwarmProfileKind::BrowserOps => (
                SwarmHierarchyMode::ExecutiveManagersWorkers,
                3,
                true,
                true,
                vec![
                    SwarmRoleSpec {
                        id: "dom_scout".into(),
                        name: "Navigator & DOM Scout".into(),
                        tier: SwarmTier::Worker,
                        mission: "Navigate target pages via solar-mcp open/snapshot and map exact selectors and flows.".into(),
                        browser_access: true,
                        enabled: true,
                    },
                    SwarmRoleSpec {
                        id: "executor".into(),
                        name: "Action & Form Executor".into(),
                        tier: SwarmTier::Worker,
                        mission: "Execute clicks, typing, form submissions, and multi-step flows via solar-mcp.".into(),
                        browser_access: true,
                        enabled: true,
                    },
                    SwarmRoleSpec {
                        id: "qa_verifier".into(),
                        name: "QA & State Verifier".into(),
                        tier: SwarmTier::Worker,
                        mission: "Verify resulting URL, DOM state, values, and visible text in Solar via solar-mcp eval/snapshot.".into(),
                        browser_access: true,
                        enabled: true,
                    },
                ],
            ),
            SwarmProfileKind::CompetitiveIntel => (
                SwarmHierarchyMode::ParallelDebate,
                3,
                false,
                true,
                vec![
                    SwarmRoleSpec {
                        id: "positioning".into(),
                        name: "Product & Positioning".into(),
                        tier: SwarmTier::Worker,
                        mission: "Compare target personas, value proposition, differentiation, and feature velocity.".into(),
                        browser_access: false,
                        enabled: true,
                    },
                    SwarmRoleSpec {
                        id: "pricing_gtm".into(),
                        name: "Pricing & GTM".into(),
                        tier: SwarmTier::Worker,
                        mission: "Analyze packaging, tiers, distribution channels, and sales motion.".into(),
                        browser_access: false,
                        enabled: true,
                    },
                    SwarmRoleSpec {
                        id: "sentiment_gaps".into(),
                        name: "Customer Sentiment & Gaps".into(),
                        tier: SwarmTier::Worker,
                        mission: "Identify recurring complaints, churn triggers, and underserved segments.".into(),
                        browser_access: false,
                        enabled: true,
                    },
                ],
            ),
            SwarmProfileKind::Custom => (
                SwarmHierarchyMode::DirectorWorkers,
                3,
                true,
                false,
                vec![
                    SwarmRoleSpec {
                        id: "researcher".into(),
                        name: "Research Worker".into(),
                        tier: SwarmTier::Worker,
                        mission: "Gather relevant evidence, options, and primary facts.".into(),
                        browser_access: false,
                        enabled: true,
                    },
                    SwarmRoleSpec {
                        id: "operator".into(),
                        name: "Browser Worker".into(),
                        tier: SwarmTier::Worker,
                        mission: "Inspect or act on live web pages via solar-mcp.".into(),
                        browser_access: true,
                        enabled: true,
                    },
                ],
            ),
        };

        Self {
            id: Uuid::new_v4(),
            name: profile.label().to_owned(),
            profile,
            hierarchy,
            coordinator_harness: Box::new(base_harness.clone()),
            worker_harness: Box::new(base_harness),
            coordinator_speed: AgentSpeedProfile::Balanced,
            worker_speed: AgentSpeedProfile::Fast,
            max_parallel_workers: max_parallel,
            enable_browser_automation: browser_on,
            require_verification_pass: verify_on,
            workers,
        }
    }

    pub fn enabled_workers(&self) -> Vec<&SwarmRoleSpec> {
        self.workers.iter().filter(|w| w.enabled).collect()
    }

    pub fn needs_critic_pass(&self) -> bool {
        self.require_verification_pass
            || matches!(
                self.hierarchy,
                SwarmHierarchyMode::ExecutiveManagersWorkers | SwarmHierarchyMode::ParallelDebate
            )
    }

    pub fn clamped_parallelism(&self) -> usize {
        self.max_parallel_workers.clamp(1, 6)
    }
}

/// Persistent JSON store for saved custom swarm configurations.
pub struct SwarmProfileStore {
    path: PathBuf,
    profiles: Vec<SwarmConfig>,
}

impl SwarmProfileStore {
    pub fn default_path() -> PathBuf {
        crate::types::active_profile_data_dir().join("swarm_profiles.json")
    }

    pub fn path_for_profile(profile_id: &str) -> PathBuf {
        crate::types::profile_data_dir_for(profile_id).join("swarm_profiles.json")
    }

    pub fn load_default() -> Self {
        Self::load_from(Self::default_path())
    }

    pub fn load_for_profile(profile_id: &str) -> Self {
        Self::load_from(Self::path_for_profile(profile_id))
    }

    pub fn load_from(path: PathBuf) -> Self {
        let profiles = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<serde_json::Value>>(&raw).ok())
            .map(|items| {
                items
                    .into_iter()
                    .filter_map(|v| serde_json::from_value::<SwarmConfig>(v).ok())
                    .collect()
            })
            .unwrap_or_default();
        Self { path, profiles }
    }

    pub fn profiles(&self) -> &[SwarmConfig] {
        &self.profiles
    }

    pub fn add(&mut self, mut config: SwarmConfig) -> SwarmConfig {
        config.id = Uuid::new_v4();
        self.profiles.push(config.clone());
        self.persist();
        config
    }

    pub fn remove(&mut self, id: Uuid) -> bool {
        let before = self.profiles.len();
        self.profiles.retain(|p| p.id != id);
        if self.profiles.len() != before {
            self.persist();
            true
        } else {
            false
        }
    }

    fn persist(&self) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.profiles) {
            let _ = std::fs::write(&self.path, json);
        }
    }
}
