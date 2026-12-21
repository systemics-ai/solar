use crate::types::HarnessKind;

#[derive(Debug, Clone)]
pub struct WorkflowPreset {
    pub id: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
    pub recommended_harness: HarnessKind,
    pub prompt: &'static str,
}

pub fn builtin_workflows() -> Vec<WorkflowPreset> {
    vec![
        WorkflowPreset {
            id: "summarize-page",
            title: "Summarize Tab",
            subtitle: "Distill key points from the active page",
            recommended_harness: HarnessKind::BrowserAgent,
            prompt: "Inspect the active browser tab and produce a concise executive summary with key takeaways and action items.",
        },
        WorkflowPreset {
            id: "freehand-extract",
            title: "Freehand Brief",
            subtitle: "Analyze browser_context.json via single bash tool",
            recommended_harness: HarnessKind::Freehand,
            prompt: "Inspect browser_context.json in your workspace, extract the key links and structure, and produce a clean markdown research brief.",
        },
        WorkflowPreset {
            id: "ax-audit",
            title: "DOM & Links",
            subtitle: "Map interactive controls and outbound links",
            recommended_harness: HarnessKind::BrowserAgent,
            prompt: "Extract the active page links and interactive elements, and summarize the main navigation paths available on this page.",
        },
        WorkflowPreset {
            id: "multi-tab",
            title: "Compare Tabs",
            subtitle: "Synthesize across all open Solar tabs",
            recommended_harness: HarnessKind::BrowserAgent,
            prompt: "List all open tabs in Solar, inspect the active tab, and synthesize a structured comparison of open research context.",
        },
    ]
}
