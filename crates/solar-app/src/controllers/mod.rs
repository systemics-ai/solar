pub mod bookmarks;
pub mod downloads;
pub mod find_bar;
pub mod shortcuts;

pub use bookmarks::BookmarkController;
pub use downloads::{DownloadController, DownloadState};
pub use find_bar::FindBarController;
pub use shortcuts::ShortcutRegistry;
