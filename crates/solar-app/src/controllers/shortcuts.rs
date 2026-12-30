use gpui::{App, KeyBinding};

use crate::browser::{
    BookmarkActiveTab, ClearBrowsingData, CloseTab, DetachActiveTab, FindInPage, FindNext,
    FindPrevious, FocusOmnibox, HardReloadTab, NavigateBack, NavigateForward, NewTab, NextTab,
    PrevTab, PrintPage, QuitApp, ReloadTab, ReopenClosedTab, SwitchTab1, SwitchTab2, SwitchTab3,
    SwitchTab4, SwitchTab5, SwitchTab6, SwitchTab7, SwitchTab8, SwitchTab9, ToggleBookmarksBar,
    ToggleDevTools, ToggleDownloads, TogglePasswords, ToggleProfiles, ToggleSidebar, ToggleTheme,
    TouchIdAutofill, ZoomIn, ZoomOut, ZoomReset,
};

#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub struct ShortcutSpec {
    pub keystroke: &'static str,
    pub label: &'static str,
    pub category: &'static str,
}

/// Declarative macOS shortcut registry and GPUI keybinding table.
pub struct ShortcutRegistry;

impl ShortcutRegistry {
    #[cfg(target_os = "macos")]
    #[allow(dead_code)]
    pub const SPECS: &'static [ShortcutSpec] = &[
        ShortcutSpec { keystroke: "cmd-l", label: "Focus Omnibox", category: "Navigation" },
        ShortcutSpec { keystroke: "cmd-r", label: "Reload Page", category: "Navigation" },
        ShortcutSpec { keystroke: "cmd-shift-r", label: "Hard Reload Page", category: "Navigation" },
        ShortcutSpec { keystroke: "cmd-p", label: "Print Page", category: "Page" },
        ShortcutSpec { keystroke: "cmd-=", label: "Zoom In", category: "View" },
        ShortcutSpec { keystroke: "cmd--", label: "Zoom Out", category: "View" },
        ShortcutSpec { keystroke: "cmd-0", label: "Actual Size", category: "View" },
        ShortcutSpec { keystroke: "cmd-[", label: "Back", category: "Navigation" },
        ShortcutSpec { keystroke: "cmd-]", label: "Forward", category: "Navigation" },
        ShortcutSpec { keystroke: "cmd-t", label: "New Tab", category: "Tabs" },
        ShortcutSpec { keystroke: "cmd-w", label: "Close Tab", category: "Tabs" },
        ShortcutSpec { keystroke: "cmd-alt-t", label: "Reopen Closed Tab", category: "History" },
        ShortcutSpec { keystroke: "cmd-shift-backspace", label: "Clear Browsing Data", category: "History" },
        ShortcutSpec { keystroke: "ctrl-tab", label: "Next Tab", category: "Tabs" },
        ShortcutSpec { keystroke: "ctrl-shift-tab", label: "Previous Tab", category: "Tabs" },
        ShortcutSpec { keystroke: "cmd-shift-n", label: "Detach Tab to Window", category: "Tabs" },
        ShortcutSpec { keystroke: "cmd-f", label: "Find in Page", category: "Page" },
        ShortcutSpec { keystroke: "cmd-g", label: "Find Next", category: "Page" },
        ShortcutSpec { keystroke: "cmd-shift-g", label: "Find Previous", category: "Page" },
        ShortcutSpec { keystroke: "cmd-d", label: "Bookmark Page", category: "Chrome" },
        ShortcutSpec { keystroke: "cmd-shift-b", label: "Toggle Bookmarks Bar", category: "Chrome" },
        ShortcutSpec { keystroke: "cmd-shift-j", label: "Toggle Downloads", category: "Chrome" },
        ShortcutSpec { keystroke: "cmd-shift-p", label: "Passwords & Touch ID", category: "Chrome" },
        ShortcutSpec { keystroke: "cmd-shift-m", label: "User Profiles", category: "Profiles" },
        ShortcutSpec { keystroke: "cmd-\\", label: "Autofill with Touch ID", category: "Chrome" },
        ShortcutSpec { keystroke: "cmd-shift-a", label: "Toggle Agent Sidebar", category: "Agent" },
        ShortcutSpec { keystroke: "cmd-alt-i", label: "Toggle DevTools", category: "Developer" },
        ShortcutSpec { keystroke: "cmd-shift-t", label: "Toggle Theme", category: "Appearance" },
        ShortcutSpec { keystroke: "cmd-q", label: "Quit Solar", category: "App" },
    ];

    #[cfg(not(target_os = "macos"))]
    #[allow(dead_code)]
    pub const SPECS: &'static [ShortcutSpec] = &[
        ShortcutSpec { keystroke: "ctrl-l", label: "Focus Omnibox", category: "Navigation" },
        ShortcutSpec { keystroke: "ctrl-r", label: "Reload Page", category: "Navigation" },
        ShortcutSpec { keystroke: "ctrl-shift-r", label: "Hard Reload Page", category: "Navigation" },
        ShortcutSpec { keystroke: "ctrl-p", label: "Print Page", category: "Page" },
        ShortcutSpec { keystroke: "ctrl-=", label: "Zoom In", category: "View" },
        ShortcutSpec { keystroke: "ctrl--", label: "Zoom Out", category: "View" },
        ShortcutSpec { keystroke: "ctrl-0", label: "Actual Size", category: "View" },
        ShortcutSpec { keystroke: "alt-left", label: "Back", category: "Navigation" },
        ShortcutSpec { keystroke: "alt-right", label: "Forward", category: "Navigation" },
        ShortcutSpec { keystroke: "ctrl-t", label: "New Tab", category: "Tabs" },
        ShortcutSpec { keystroke: "ctrl-w", label: "Close Tab", category: "Tabs" },
        ShortcutSpec { keystroke: "ctrl-shift-t", label: "Reopen Closed Tab", category: "History" },
        ShortcutSpec { keystroke: "ctrl-shift-delete", label: "Clear Browsing Data", category: "History" },
        ShortcutSpec { keystroke: "ctrl-tab", label: "Next Tab", category: "Tabs" },
        ShortcutSpec { keystroke: "ctrl-shift-tab", label: "Previous Tab", category: "Tabs" },
        ShortcutSpec { keystroke: "ctrl-shift-n", label: "Detach Tab to Window", category: "Tabs" },
        ShortcutSpec { keystroke: "ctrl-f", label: "Find in Page", category: "Page" },
        ShortcutSpec { keystroke: "ctrl-g", label: "Find Next", category: "Page" },
        ShortcutSpec { keystroke: "ctrl-shift-g", label: "Find Previous", category: "Page" },
        ShortcutSpec { keystroke: "ctrl-d", label: "Bookmark Page", category: "Chrome" },
        ShortcutSpec { keystroke: "ctrl-shift-b", label: "Toggle Bookmarks Bar", category: "Chrome" },
        ShortcutSpec { keystroke: "ctrl-j", label: "Toggle Downloads", category: "Chrome" },
        ShortcutSpec { keystroke: "ctrl-shift-p", label: "Passwords & Autofill", category: "Chrome" },
        ShortcutSpec { keystroke: "ctrl-shift-m", label: "User Profiles", category: "Profiles" },
        ShortcutSpec { keystroke: "ctrl-\\", label: "Unlock & Autofill", category: "Chrome" },
        ShortcutSpec { keystroke: "ctrl-shift-a", label: "Toggle Agent Sidebar", category: "Agent" },
        ShortcutSpec { keystroke: "ctrl-shift-i", label: "Toggle DevTools", category: "Developer" },
        ShortcutSpec { keystroke: "ctrl-alt-t", label: "Toggle Theme", category: "Appearance" },
        ShortcutSpec { keystroke: "ctrl-q", label: "Quit Solar", category: "App" },
    ];

    pub fn bind_all(cx: &mut App) {
        #[cfg(target_os = "macos")]
        cx.bind_keys([
            KeyBinding::new("cmd-l", FocusOmnibox, None),
            KeyBinding::new("cmd-t", NewTab, None),
            KeyBinding::new("cmd-w", CloseTab, None),
            KeyBinding::new("cmd-alt-t", ReopenClosedTab, None),
            KeyBinding::new("cmd-shift-backspace", ClearBrowsingData, None),
            KeyBinding::new("cmd-r", ReloadTab, None),
            KeyBinding::new("cmd-shift-r", HardReloadTab, None),
            KeyBinding::new("cmd-p", PrintPage, None),
            KeyBinding::new("cmd-=", ZoomIn, None),
            KeyBinding::new("cmd--", ZoomOut, None),
            KeyBinding::new("cmd-0", ZoomReset, None),
            KeyBinding::new("cmd-[", NavigateBack, None),
            KeyBinding::new("cmd-]", NavigateForward, None),
            KeyBinding::new("ctrl-tab", NextTab, None),
            KeyBinding::new("ctrl-shift-tab", PrevTab, None),
            KeyBinding::new("cmd-shift-n", DetachActiveTab, None),
            KeyBinding::new("cmd-1", SwitchTab1, None),
            KeyBinding::new("cmd-2", SwitchTab2, None),
            KeyBinding::new("cmd-3", SwitchTab3, None),
            KeyBinding::new("cmd-4", SwitchTab4, None),
            KeyBinding::new("cmd-5", SwitchTab5, None),
            KeyBinding::new("cmd-6", SwitchTab6, None),
            KeyBinding::new("cmd-7", SwitchTab7, None),
            KeyBinding::new("cmd-8", SwitchTab8, None),
            KeyBinding::new("cmd-9", SwitchTab9, None),
            KeyBinding::new("cmd-f", FindInPage, None),
            KeyBinding::new("cmd-g", FindNext, None),
            KeyBinding::new("cmd-shift-g", FindPrevious, None),
            KeyBinding::new("cmd-d", BookmarkActiveTab, None),
            KeyBinding::new("cmd-shift-b", ToggleBookmarksBar, None),
            KeyBinding::new("cmd-shift-j", ToggleDownloads, None),
            KeyBinding::new("cmd-shift-p", TogglePasswords, None),
            KeyBinding::new("cmd-shift-m", ToggleProfiles, None),
            KeyBinding::new("cmd-\\", TouchIdAutofill, None),
            KeyBinding::new("cmd-shift-a", ToggleSidebar, None),
            KeyBinding::new("cmd-alt-i", ToggleDevTools, None),
            KeyBinding::new("cmd-shift-t", ToggleTheme, None),
            KeyBinding::new("cmd-q", QuitApp, None),
        ]);

        #[cfg(not(target_os = "macos"))]
        cx.bind_keys([
            KeyBinding::new("ctrl-l", FocusOmnibox, None),
            KeyBinding::new("ctrl-t", NewTab, None),
            KeyBinding::new("ctrl-w", CloseTab, None),
            KeyBinding::new("ctrl-shift-t", ReopenClosedTab, None),
            KeyBinding::new("ctrl-shift-delete", ClearBrowsingData, None),
            KeyBinding::new("ctrl-r", ReloadTab, None),
            KeyBinding::new("f5", ReloadTab, None),
            KeyBinding::new("ctrl-shift-r", HardReloadTab, None),
            KeyBinding::new("ctrl-f5", HardReloadTab, None),
            KeyBinding::new("ctrl-p", PrintPage, None),
            KeyBinding::new("ctrl-=", ZoomIn, None),
            KeyBinding::new("ctrl--", ZoomOut, None),
            KeyBinding::new("ctrl-0", ZoomReset, None),
            KeyBinding::new("alt-left", NavigateBack, None),
            KeyBinding::new("alt-right", NavigateForward, None),
            KeyBinding::new("ctrl-tab", NextTab, None),
            KeyBinding::new("ctrl-shift-tab", PrevTab, None),
            KeyBinding::new("ctrl-shift-n", DetachActiveTab, None),
            KeyBinding::new("ctrl-1", SwitchTab1, None),
            KeyBinding::new("ctrl-2", SwitchTab2, None),
            KeyBinding::new("ctrl-3", SwitchTab3, None),
            KeyBinding::new("ctrl-4", SwitchTab4, None),
            KeyBinding::new("ctrl-5", SwitchTab5, None),
            KeyBinding::new("ctrl-6", SwitchTab6, None),
            KeyBinding::new("ctrl-7", SwitchTab7, None),
            KeyBinding::new("ctrl-8", SwitchTab8, None),
            KeyBinding::new("ctrl-9", SwitchTab9, None),
            KeyBinding::new("ctrl-f", FindInPage, None),
            KeyBinding::new("ctrl-g", FindNext, None),
            KeyBinding::new("f3", FindNext, None),
            KeyBinding::new("ctrl-shift-g", FindPrevious, None),
            KeyBinding::new("shift-f3", FindPrevious, None),
            KeyBinding::new("ctrl-d", BookmarkActiveTab, None),
            KeyBinding::new("ctrl-shift-b", ToggleBookmarksBar, None),
            KeyBinding::new("ctrl-j", ToggleDownloads, None),
            KeyBinding::new("ctrl-shift-j", ToggleDownloads, None),
            KeyBinding::new("ctrl-shift-p", TogglePasswords, None),
            KeyBinding::new("ctrl-shift-m", ToggleProfiles, None),
            KeyBinding::new("ctrl-\\", TouchIdAutofill, None),
            KeyBinding::new("ctrl-shift-a", ToggleSidebar, None),
            KeyBinding::new("ctrl-shift-i", ToggleDevTools, None),
            KeyBinding::new("f12", ToggleDevTools, None),
            KeyBinding::new("ctrl-alt-t", ToggleTheme, None),
            KeyBinding::new("ctrl-q", QuitApp, None),
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn shortcut_registry_has_unique_keystrokes() {
        let mut seen = HashSet::new();
        for spec in ShortcutRegistry::SPECS {
            assert!(
                seen.insert(spec.keystroke),
                "Duplicate shortcut keystroke: {}",
                spec.keystroke
            );
        }
    }

    #[test]
    fn shortcut_registry_keystrokes_parse_in_gpui() {
        for spec in ShortcutRegistry::SPECS {
            assert!(
                gpui::Keystroke::parse(spec.keystroke).is_ok(),
                "GPUI failed to parse keystroke: {}",
                spec.keystroke
            );
        }
        assert!(gpui::Keystroke::parse("cmd-\\").is_ok());
        assert!(gpui::Keystroke::parse("cmd-=").is_ok());
        assert!(gpui::Keystroke::parse("cmd--").is_ok());
        assert!(gpui::Keystroke::parse("cmd-0").is_ok());
        assert!(gpui::Keystroke::parse("cmd-p").is_ok());
        assert!(gpui::Keystroke::parse("cmd-shift-r").is_ok());
    }
}
