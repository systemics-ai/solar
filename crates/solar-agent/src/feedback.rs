use std::collections::{HashMap, HashSet};
use std::fs::{OpenOptions, create_dir_all};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FeedbackRating {
    Up,
    Down,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedbackRecord {
    pub id: Uuid,
    pub timestamp: DateTime<Utc>,
    pub session_id: Uuid,
    pub turn_index: usize,
    pub prompt: String,
    pub response: String,
    pub rating: FeedbackRating,
    pub reason: Option<String>,
    pub harness: String,
    pub provider: String,
    pub model: String,
    pub speed_profile: String,
    pub swarm_profile: Option<String>,
    pub active_url: String,
    pub tool_trace: Vec<String>,
    pub elapsed_ms: u64,
    pub total_tokens: u64,
    pub steps: usize,
    pub estimated_cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DpoPair {
    pub id: Uuid,
    pub timestamp: DateTime<Utc>,
    pub prompt: String,
    pub chosen: String,
    pub rejected: String,
    pub chosen_harness: String,
    pub rejected_harness: String,
    pub rejected_reason: Option<String>,
    pub chosen_elapsed_ms: u64,
    pub rejected_elapsed_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessFeedbackScore {
    pub harness: String,
    pub up: usize,
    pub down: usize,
    pub avg_elapsed_ms: u64,
}

#[derive(Debug, Clone, Default)]
pub struct FeedbackStats {
    pub up_count: usize,
    pub down_count: usize,
    pub dpo_pair_count: usize,
    pub by_harness: Vec<HarnessFeedbackScore>,
    pub top_negative_reasons: Vec<(String, usize)>,
}

/// Persistent local RLHF / DPO preference store (`feedback.jsonl` + `dpo_pairs.jsonl`).
pub struct FeedbackStore {
    dir: PathBuf,
    records: Vec<FeedbackRecord>,
    pairs: Vec<DpoPair>,
}

impl FeedbackStore {
    pub fn default_dir() -> PathBuf {
        crate::types::active_profile_data_dir().join("feedback")
    }

    pub fn dir_for_profile(profile_id: &str) -> PathBuf {
        crate::types::profile_data_dir_for(profile_id).join("feedback")
    }

    pub fn load_default() -> Self {
        Self::load_from(Self::default_dir())
    }

    pub fn load_for_profile(profile_id: &str) -> Self {
        Self::load_from(Self::dir_for_profile(profile_id))
    }

    pub fn load_from(dir: PathBuf) -> Self {
        let records = read_jsonl::<FeedbackRecord>(&dir.join("feedback.jsonl"));
        let pairs = read_jsonl::<DpoPair>(&dir.join("dpo_pairs.jsonl"));
        Self {
            dir,
            records,
            pairs,
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.dir
    }

    /// Records or updates a rating for `(session_id, turn_index)`. When both an `Up` and
    /// a `Down` exist for the same normalized prompt, automatically mints a new `DpoPair`.
    pub fn record(&mut self, rec: FeedbackRecord) -> Option<DpoPair> {
        if let Some(existing) = self
            .records
            .iter_mut()
            .find(|r| r.session_id == rec.session_id && r.turn_index == rec.turn_index)
        {
            existing.rating = rec.rating;
            if rec.reason.is_some() {
                existing.reason = rec.reason.clone();
            }
            existing.timestamp = rec.timestamp;
            self.rewrite_records();
        } else {
            self.records.push(rec.clone());
            self.append_record(&rec);
        }

        let norm = normalize_prompt(&rec.prompt);
        if norm.is_empty() {
            return None;
        }

        // Find matching opposite-rated responses for the same normalized prompt.
        let opposite_rating = match rec.rating {
            FeedbackRating::Up => FeedbackRating::Down,
            FeedbackRating::Down => FeedbackRating::Up,
        };
        let mut created_pair: Option<DpoPair> = None;
        let candidates: Vec<FeedbackRecord> = self
            .records
            .iter()
            .filter(|r| normalize_prompt(&r.prompt) == norm && r.rating == opposite_rating)
            .cloned()
            .collect();

        for other in candidates {
            let (chosen, rejected) = match rec.rating {
                FeedbackRating::Up => (&rec, &other),
                FeedbackRating::Down => (&other, &rec),
            };
            if chosen.response.trim().is_empty()
                || rejected.response.trim().is_empty()
                || chosen.response.trim() == rejected.response.trim()
            {
                continue;
            }
            let already_exists = self.pairs.iter().any(|p| {
                normalize_prompt(&p.prompt) == norm
                    && p.chosen.trim() == chosen.response.trim()
                    && p.rejected.trim() == rejected.response.trim()
            });
            if already_exists {
                continue;
            }
            let pair = DpoPair {
                id: Uuid::new_v4(),
                timestamp: Utc::now(),
                prompt: chosen.prompt.clone(),
                chosen: chosen.response.clone(),
                rejected: rejected.response.clone(),
                chosen_harness: chosen.harness.clone(),
                rejected_harness: rejected.harness.clone(),
                rejected_reason: rejected.reason.clone(),
                chosen_elapsed_ms: chosen.elapsed_ms,
                rejected_elapsed_ms: rejected.elapsed_ms,
            };
            self.pairs.push(pair.clone());
            self.append_pair(&pair);
            created_pair = Some(pair);
        }

        created_pair
    }

    pub fn stats(&self) -> FeedbackStats {
        let mut up_count = 0usize;
        let mut down_count = 0usize;
        let mut harness_map: HashMap<String, (usize, usize, u64, usize)> = HashMap::new();
        let mut reason_map: HashMap<String, usize> = HashMap::new();

        for rec in &self.records {
            match rec.rating {
                FeedbackRating::Up => up_count += 1,
                FeedbackRating::Down => {
                    down_count += 1;
                    if let Some(reason) = rec.reason.as_deref().map(str::trim)
                        && !reason.is_empty()
                    {
                        *reason_map.entry(reason.to_owned()).or_insert(0) += 1;
                    }
                }
            }
            let entry = harness_map.entry(rec.harness.clone()).or_insert((0, 0, 0, 0));
            match rec.rating {
                FeedbackRating::Up => entry.0 += 1,
                FeedbackRating::Down => entry.1 += 1,
            }
            entry.2 += rec.elapsed_ms;
            entry.3 += 1;
        }

        let mut by_harness: Vec<HarnessFeedbackScore> = harness_map
            .into_iter()
            .map(|(harness, (up, down, sum_ms, n))| HarnessFeedbackScore {
                harness,
                up,
                down,
                avg_elapsed_ms: if n > 0 { sum_ms / n as u64 } else { 0 },
            })
            .collect();
        by_harness.sort_by(|a, b| (b.up + b.down).cmp(&(a.up + a.down)));

        let mut top_negative_reasons: Vec<(String, usize)> = reason_map.into_iter().collect();
        top_negative_reasons.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        FeedbackStats {
            up_count,
            down_count,
            dpo_pair_count: self.pairs.len(),
            by_harness,
            top_negative_reasons,
        }
    }

    /// Distills user feedback into a concise <=100-word prompt guidance block.
    pub fn build_preference_guidance(&self, max_reasons: usize) -> Option<String> {
        let stats = self.stats();
        if stats.up_count == 0 && stats.down_count == 0 {
            return None;
        }
        let mut lines: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for (reason, count) in stats.top_negative_reasons.iter().take(max_reasons) {
            if seen.insert(reason.to_lowercase()) {
                let directive = match reason.to_lowercase().as_str() {
                    "too slow" => "Minimize round-trips and act directly in parallel/batched steps.",
                    "didn't automate" => "Execute live browser actions via solar-mcp rather than only describing them.",
                    "inaccurate" => "Verify prices, specs, URLs, and DOM values from live pages or primary sources before answering.",
                    "too verbose" => "Keep responses crisp, structured, and scannable with concise bullet points.",
                    _ => "Avoid previously flagged issue.",
                };
                lines.push(format!("- Avoid \"{reason}\" ({count}x): {directive}"));
            }
        }
        if let Some(best) = stats.by_harness.iter().find(|h| h.up > h.down) {
            lines.push(format!(
                "- User prefers outputs matching top-rated runs ({} up / {} down, avg {:.1}s).",
                best.up,
                best.down,
                best.avg_elapsed_ms as f64 / 1000.0
            ));
        }
        if lines.is_empty() {
            return None;
        }
        let mut block = format!("[Learned User Preferences]\n{}", lines.join("\n"));
        if block.split_whitespace().count() > 95 {
            block = block.split_whitespace().take(95).collect::<Vec<_>>().join(" ");
        }
        Some(block)
    }

    /// Export standard DPO JSONL (`{"prompt","chosen","rejected","meta"}`) for fine-tuning or evals.
    pub fn export_dpo_dataset(&self, dest: &Path) -> Result<usize> {
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            create_dir_all(parent)?;
        }
        let mut out = String::new();
        for pair in &self.pairs {
            let line = serde_json::json!({
                "prompt": pair.prompt,
                "chosen": pair.chosen,
                "rejected": pair.rejected,
                "meta": {
                    "id": pair.id,
                    "timestamp": pair.timestamp,
                    "chosen_harness": pair.chosen_harness,
                    "rejected_harness": pair.rejected_harness,
                    "rejected_reason": pair.rejected_reason,
                    "chosen_elapsed_ms": pair.chosen_elapsed_ms,
                    "rejected_elapsed_ms": pair.rejected_elapsed_ms,
                }
            });
            out.push_str(&serde_json::to_string(&line)?);
            out.push('\n');
        }
        std::fs::write(dest, out)?;
        Ok(self.pairs.len())
    }

    fn append_record(&self, rec: &FeedbackRecord) {
        append_jsonl(&self.dir.join("feedback.jsonl"), rec);
    }

    fn append_pair(&self, pair: &DpoPair) {
        append_jsonl(&self.dir.join("dpo_pairs.jsonl"), pair);
    }

    fn rewrite_records(&self) {
        let _ = create_dir_all(&self.dir);
        let path = self.dir.join("feedback.jsonl");
        let mut buf = String::new();
        for rec in &self.records {
            if let Ok(line) = serde_json::to_string(rec) {
                buf.push_str(&line);
                buf.push('\n');
            }
        }
        let _ = std::fs::write(path, buf);
    }
}

fn normalize_prompt(prompt: &str) -> String {
    prompt.trim().split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn read_jsonl<T: for<'de> Deserialize<'de>>(path: &Path) -> Vec<T> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    raw.lines()
        .filter_map(|line| {
            let t = line.trim();
            if t.is_empty() {
                None
            } else {
                serde_json::from_str::<T>(t).ok()
            }
        })
        .collect()
}

fn append_jsonl<T: Serialize>(path: &Path, item: &T) {
    if let Some(parent) = path.parent() {
        let _ = create_dir_all(parent);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path)
        && let Ok(line) = serde_json::to_string(item)
    {
        let _ = writeln!(file, "{line}");
    }
}
