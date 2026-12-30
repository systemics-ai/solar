use std::path::PathBuf;

use chrono::{DateTime, Utc};
use solar_engine::DownloadEvent;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadState {
    InProgress,
    Completed,
    Cancelled,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct DownloadItem {
    pub guid: String,
    pub filename: String,
    pub url: String,
    pub save_dir: PathBuf,
    pub total_bytes: u64,
    pub received_bytes: u64,
    pub state: DownloadState,
    pub started_at: DateTime<Utc>,
}

impl DownloadItem {
    pub fn progress_label(&self) -> String {
        match self.state {
            DownloadState::Completed => format!("Done · {}", format_bytes(self.received_bytes.max(self.total_bytes))),
            DownloadState::Cancelled => "Cancelled".into(),
            DownloadState::InProgress => {
                if self.total_bytes > 0 {
                    let pct = ((self.received_bytes as f64 / self.total_bytes as f64) * 100.0)
                        .clamp(0.0, 100.0) as u8;
                    format!(
                        "{pct}% · {} / {}",
                        format_bytes(self.received_bytes),
                        format_bytes(self.total_bytes)
                    )
                } else {
                    format_bytes(self.received_bytes)
                }
            }
        }
    }

    pub fn full_path(&self) -> PathBuf {
        self.save_dir.join(&self.filename)
    }
}

/// Manages active and completed browser downloads.
pub struct DownloadController {
    items: Vec<DownloadItem>,
    pub download_dir: PathBuf,
    pub panel_open: bool,
}

impl Default for DownloadController {
    fn default() -> Self {
        let download_dir = dirs::download_dir().unwrap_or_else(std::env::temp_dir);
        Self {
            items: Vec::new(),
            download_dir,
            panel_open: false,
        }
    }
}

impl DownloadController {
    pub fn items(&self) -> &[DownloadItem] {
        &self.items
    }

    pub fn active_count(&self) -> usize {
        self.items
            .iter()
            .filter(|d| d.state == DownloadState::InProgress)
            .count()
    }

    pub fn toggle_panel(&mut self) {
        self.panel_open = !self.panel_open;
    }

    pub fn clear_completed(&mut self) {
        self.items.retain(|d| d.state == DownloadState::InProgress);
    }

    pub fn apply_event(&mut self, event: DownloadEvent) {
        match event {
            DownloadEvent::Started {
                guid,
                url,
                suggested_filename,
            } => {
                let filename = if suggested_filename.trim().is_empty() {
                    "download".into()
                } else {
                    suggested_filename
                };
                self.items.insert(
                    0,
                    DownloadItem {
                        guid,
                        filename,
                        url,
                        save_dir: self.download_dir.clone(),
                        total_bytes: 0,
                        received_bytes: 0,
                        state: DownloadState::InProgress,
                        started_at: Utc::now(),
                    },
                );
                self.panel_open = true;
            }
            DownloadEvent::Progress {
                guid,
                total_bytes,
                received_bytes,
                state,
            } => {
                if let Some(item) = self.items.iter_mut().find(|d| d.guid == guid) {
                    item.total_bytes = total_bytes;
                    item.received_bytes = received_bytes;
                    item.state = match state.as_str() {
                        "completed" => DownloadState::Completed,
                        "canceled" | "cancelled" => DownloadState::Cancelled,
                        _ => DownloadState::InProgress,
                    };
                }
            }
        }
    }

    pub fn reveal_in_finder(&self, guid: &str) {
        if let Some(item) = self.items.iter().find(|d| d.guid == guid) {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            let target = item.full_path();
            #[cfg(target_os = "macos")]
            {
                let arg = if target.exists() {
                    target
                } else {
                    item.save_dir.clone()
                };
                let _ = std::process::Command::new("open")
                    .args(["-R", &arg.to_string_lossy()])
                    .spawn();
            }
            #[cfg(target_os = "windows")]
            {
                if target.exists() {
                    let _ = std::process::Command::new("explorer.exe")
                        .arg(format!("/select,{}", target.display()))
                        .spawn();
                } else {
                    let _ = std::process::Command::new("explorer.exe")
                        .arg(&item.save_dir)
                        .spawn();
                }
            }
            #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
            {
                let _ = std::process::Command::new("xdg-open")
                    .arg(&item.save_dir)
                    .spawn();
            }
        }
    }
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_controller_tracks_lifecycle() {
        let mut ctrl = DownloadController::default();
        ctrl.apply_event(DownloadEvent::Started {
            guid: "dl-1".into(),
            url: "https://example.com/archive.zip".into(),
            suggested_filename: "archive.zip".into(),
        });
        assert_eq!(ctrl.active_count(), 1);
        assert!(ctrl.panel_open);

        ctrl.apply_event(DownloadEvent::Progress {
            guid: "dl-1".into(),
            total_bytes: 2048,
            received_bytes: 2048,
            state: "completed".into(),
        });
        assert_eq!(ctrl.active_count(), 0);
        assert_eq!(ctrl.items()[0].state, DownloadState::Completed);
        assert_eq!(ctrl.items()[0].progress_label(), "Done · 2 KB");

        ctrl.clear_completed();
        assert!(ctrl.items().is_empty());
    }
}
