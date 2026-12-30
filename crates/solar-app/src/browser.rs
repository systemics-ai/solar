use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{Local, Utc};
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, DragMoveEvent, Entity, FocusHandle,
    Focusable, Hsla, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, RenderImage, ScrollEvent, ScrollHandle, Task, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowOptions, actions, div, img, point, prelude::*,
    px, rgb, rgba, size, svg,
};
#[cfg(target_os = "macos")]
use gpui::{BorderStyle, ContentMask, Corners, Edges, NativeView, PaintQuad, canvas};
#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2_app_kit::NSView;
use solar_agent::{
    AgentEvent, AgentSpeedProfile, CustomOpenAiEndpoint, DEFAULT_PROFILE_ID, ExternalCliKind,
    FeedbackRating, FeedbackRecord, GUEST_PROFILE_ID, HarnessKind, OAuthLaunch, ProviderKind,
    SwarmConfig, SwarmHierarchyMode, SwarmNodeStatus, SwarmProfileKind, SwarmTier, WorkflowPreset,
    builtin_workflows, discover_models_for_target, run_agent, start_provider_auth,
};
use solar_engine::{
    BrowserEngine, ChromiumConfig, EngineStatus, MouseButtonKind, MouseEventType, NativeCommand,
    TabColor, TabGroup, TabGroupId, TabId, TabInfo, TabLifecycle, auto_name_and_color_for_tabs,
    normalize_omnibox_input, normalize_tab_strip_order, tabs_to_close_left, tabs_to_close_others,
    tabs_to_close_right,
};
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch};

use crate::cef_runtime::{self, CefUiEvent};
use crate::controllers::{
    BookmarkController, DetectedPasswordManager, DownloadController, DownloadState,
    FindBarController, HistoryController, InputRect, LoginFieldKind, LoginSignalKind,
    PasswordManagerKind, ProfileColor, ProfileRegistry, ProfileSettings, ProfileThemePref,
    SavedAccountHint, SavedPaneSizes, SavedSession, StoredCredential, TouchIdAvailability,
    authenticate_touch_id, build_autofill_js, build_fill_generated_password_js, build_fill_otp_js,
    check_touch_id_availability, detect_available_managers, encode_harness_slug, extract_host,
    generate_strong_password, host_candidates_for_url, is_onepassword_app_installed,
    is_onepassword_cli_installed, list_saved_accounts_for_url, login_detector_poll_js,
    lookup_onepassword_only_for_url, open_onepassword_app, parse_login_signals,
    save_keychain_credential, save_onepassword_credential, unlock_and_lookup_credentials_for_url,
};
use crate::input::{SolarTextInput, TextInputEvent};
use crate::sidebar::{AgentSidebarState, ModelCatalogState, SwarmNodeState, ThreadItem};
use crate::theme::{SolarTheme, ThemeMode};
use crate::viewport::{ViewportBoundsObserver, viewport_frame_to_render_image};

actions!(
    solar_browser,
    [
        FocusOmnibox,
        NewTab,
        CloseTab,
        ReopenClosedTab,
        ClearBrowsingData,
        NextTab,
        PrevTab,
        DetachActiveTab,
        SwitchTab1,
        SwitchTab2,
        SwitchTab3,
        SwitchTab4,
        SwitchTab5,
        SwitchTab6,
        SwitchTab7,
        SwitchTab8,
        SwitchTab9,
        ReloadTab,
        HardReloadTab,
        PrintPage,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        NavigateBack,
        NavigateForward,
        FindInPage,
        FindNext,
        FindPrevious,
        BookmarkActiveTab,
        ToggleBookmarksBar,
        ToggleDevTools,
        ToggleDownloads,
        TogglePasswords,
        ToggleProfiles,
        TouchIdAutofill,
        ToggleSidebar,
        ToggleTheme,
        QuitApp,
    ]
);

enum PasswordUiEvent {
    AutofillFinished {
        status: String,
        is_error: bool,
        matches: Vec<StoredCredential>,
        cache_host: Option<String>,
    },
    SaveFinished {
        status: String,
        is_error: bool,
    },
    BannerSaveFinished {
        status: String,
        is_error: bool,
    },
    LoginFormDetected {
        host: String,
        url: String,
        has_user_input: bool,
        has_pass_input: bool,
        saved_accounts: Vec<SavedAccountHint>,
    },
    LoginInputFocused {
        host: String,
        url: String,
        field_kind: LoginFieldKind,
        rect: InputRect,
        saved_accounts: Vec<SavedAccountHint>,
    },
    LoginInputBlurred,
    DraftUpdated {
        host: String,
        url: String,
        username: String,
        password: String,
    },
    CredentialsSubmitted {
        host: String,
        username: String,
        password: String,
    },
}

#[derive(Debug, Clone)]
struct PendingPermissionPrompt {
    id: u64,
    origin: String,
    host: String,
    label: String,
    is_media: bool,
}

#[derive(Debug, Clone)]
struct InlineAutofillState {
    host: String,
    url: String,
    field_kind: LoginFieldKind,
    rect: InputRect,
    saved_accounts: Vec<SavedAccountHint>,
}

#[derive(Debug, Clone)]
struct AutofillBannerState {
    host: String,
    account: SavedAccountHint,
    has_user_input: bool,
    has_pass_input: bool,
}

#[derive(Clone)]
struct PendingSaveLogin {
    host: String,
    username: String,
    password: String,
}

impl std::fmt::Debug for PendingSaveLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingSaveLogin")
            .field("host", &self.host)
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

#[cfg(target_os = "macos")]
struct NativeTabView {
    #[allow(dead_code)]
    host_ns_view: Retained<NSView>,
    native_view: NativeView,
}

#[cfg(not(target_os = "macos"))]
struct NativeTabView {
    #[allow(dead_code)]
    last_size: (u32, u32, u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TabMenuTarget {
    Tab(TabId),
    Group(TabGroupId),
}

#[derive(Debug, Clone)]
struct TabContextMenuState {
    target: TabMenuTarget,
    anchor: Point<Pixels>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TabDropHint {
    InsertBefore(TabId),
    GroupWith(TabId),
    InsertAfter(TabId),
    JoinGroup(TabGroupId),
}

#[derive(Debug, Clone)]
struct DraggedTab {
    tab_id: TabId,
    title: String,
    swatch_rgb: Option<u32>,
    theme_mode: ThemeMode,
}

impl Render for DraggedTab {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = SolarTheme::for_mode(self.theme_mode);
        let label: String = self.title.chars().take(24).collect();
        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(26.0))
            .max_w(px(200.0))
            .px(px(10.0))
            .gap(px(6.0))
            .rounded(theme.radius_pill())
            .bg(theme.overlay_glass)
            .border_1()
            .border_color(theme.border_strong)
            .shadow(theme.glass_popover_shadow())
            .when_some(self.swatch_rgb, |el, color_rgb| {
                el.child(div().size(px(7.0)).rounded_full().bg(rgb(color_rgb)))
            })
            .child(
                div()
                    .truncate()
                    .text_size(px(11.5))
                    .text_color(theme.text_primary)
                    .child(label),
            )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaneResizeKind {
    AgentSidebarWidth,
    AgentComposerHeight,
    ModelDropdownHeight,
    PasswordsWidth,
    PasswordsHeight,
    PasswordsCorner,
    DownloadsWidth,
    DownloadsHeight,
    DownloadsCorner,
    FindBarWidth,
    PermissionWidth,
    LoginBannerWidth,
    ProfilesWidth,
    ProfilesHeight,
    ProfilesCorner,
}

impl PaneResizeKind {
    fn cursor_style(self) -> CursorStyle {
        match self {
            Self::AgentSidebarWidth => CursorStyle::ResizeColumn,
            Self::AgentComposerHeight | Self::ModelDropdownHeight => CursorStyle::ResizeRow,
            Self::PasswordsWidth
            | Self::DownloadsWidth
            | Self::FindBarWidth
            | Self::PermissionWidth
            | Self::LoginBannerWidth
            | Self::ProfilesWidth => CursorStyle::ResizeLeftRight,
            Self::PasswordsHeight | Self::DownloadsHeight | Self::ProfilesHeight => {
                CursorStyle::ResizeUpDown
            }
            Self::PasswordsCorner | Self::DownloadsCorner | Self::ProfilesCorner => {
                CursorStyle::ResizeUpRightDownLeft
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PaneResizeDrag(PaneResizeKind);

struct EmptyResizeGhost;

impl Render for EmptyResizeGhost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size(px(0.0))
    }
}

#[derive(Debug, Clone, Copy)]
struct PaneResizeAnchor {
    kind: PaneResizeKind,
    start_mouse: Point<Pixels>,
    start_width: f32,
    start_height: f32,
}

const DEFAULT_AGENT_SIDEBAR_WIDTH: f32 = 400.0;
const DEFAULT_AGENT_COMPOSER_HEIGHT: f32 = 40.0;
const DEFAULT_MODEL_DROPDOWN_HEIGHT: f32 = 220.0;
const DEFAULT_PASSWORDS_WIDTH: f32 = 360.0;
const DEFAULT_PASSWORDS_HEIGHT: f32 = 600.0;
const DEFAULT_DOWNLOADS_WIDTH: f32 = 340.0;
const DEFAULT_DOWNLOADS_HEIGHT: f32 = 360.0;
const DEFAULT_FIND_BAR_WIDTH: f32 = 336.0;
const DEFAULT_PERMISSION_WIDTH: f32 = 300.0;
const DEFAULT_LOGIN_BANNER_WIDTH: f32 = 340.0;
const DEFAULT_PROFILES_WIDTH: f32 = 380.0;
const DEFAULT_PROFILES_HEIGHT: f32 = 620.0;

#[derive(Debug, Clone, Copy)]
struct PaneLayoutState {
    agent_sidebar_width: f32,
    agent_composer_height: f32,
    model_dropdown_height: f32,
    model_dropdown_height_pinned: bool,
    passwords_width: f32,
    passwords_height: f32,
    passwords_height_pinned: bool,
    downloads_width: f32,
    downloads_height: f32,
    downloads_height_pinned: bool,
    find_bar_width: f32,
    permission_width: f32,
    login_banner_width: f32,
    profiles_width: f32,
    profiles_height: f32,
    profiles_height_pinned: bool,
}

impl Default for PaneLayoutState {
    fn default() -> Self {
        Self {
            agent_sidebar_width: DEFAULT_AGENT_SIDEBAR_WIDTH,
            agent_composer_height: DEFAULT_AGENT_COMPOSER_HEIGHT,
            model_dropdown_height: DEFAULT_MODEL_DROPDOWN_HEIGHT,
            model_dropdown_height_pinned: false,
            passwords_width: DEFAULT_PASSWORDS_WIDTH,
            passwords_height: DEFAULT_PASSWORDS_HEIGHT,
            passwords_height_pinned: false,
            downloads_width: DEFAULT_DOWNLOADS_WIDTH,
            downloads_height: DEFAULT_DOWNLOADS_HEIGHT,
            downloads_height_pinned: false,
            find_bar_width: DEFAULT_FIND_BAR_WIDTH,
            permission_width: DEFAULT_PERMISSION_WIDTH,
            login_banner_width: DEFAULT_LOGIN_BANNER_WIDTH,
            profiles_width: DEFAULT_PROFILES_WIDTH,
            profiles_height: DEFAULT_PROFILES_HEIGHT,
            profiles_height_pinned: false,
        }
    }
}

impl PaneLayoutState {
    fn from_saved(saved: &SavedPaneSizes) -> Self {
        Self {
            agent_sidebar_width: saved
                .agent_sidebar_width
                .map(|v| (v as f32).clamp(260.0, 1200.0))
                .unwrap_or(DEFAULT_AGENT_SIDEBAR_WIDTH),
            agent_composer_height: saved
                .agent_composer_height
                .map(|v| (v as f32).clamp(38.0, 300.0))
                .unwrap_or(DEFAULT_AGENT_COMPOSER_HEIGHT),
            model_dropdown_height: saved
                .model_dropdown_height
                .map(|v| (v as f32).clamp(120.0, 520.0))
                .unwrap_or(DEFAULT_MODEL_DROPDOWN_HEIGHT),
            model_dropdown_height_pinned: saved.model_dropdown_height_pinned,
            passwords_width: saved
                .passwords_width
                .map(|v| (v as f32).clamp(280.0, 760.0))
                .unwrap_or(DEFAULT_PASSWORDS_WIDTH),
            passwords_height: saved
                .passwords_height
                .map(|v| (v as f32).clamp(240.0, 860.0))
                .unwrap_or(DEFAULT_PASSWORDS_HEIGHT),
            passwords_height_pinned: saved.passwords_height_pinned,
            downloads_width: saved
                .downloads_width
                .map(|v| (v as f32).clamp(260.0, 760.0))
                .unwrap_or(DEFAULT_DOWNLOADS_WIDTH),
            downloads_height: saved
                .downloads_height
                .map(|v| (v as f32).clamp(180.0, 820.0))
                .unwrap_or(DEFAULT_DOWNLOADS_HEIGHT),
            downloads_height_pinned: saved.downloads_height_pinned,
            find_bar_width: saved
                .find_bar_width
                .map(|v| (v as f32).clamp(240.0, 720.0))
                .unwrap_or(DEFAULT_FIND_BAR_WIDTH),
            permission_width: saved
                .permission_width
                .map(|v| (v as f32).clamp(240.0, 640.0))
                .unwrap_or(DEFAULT_PERMISSION_WIDTH),
            login_banner_width: saved
                .login_banner_width
                .map(|v| (v as f32).clamp(260.0, 680.0))
                .unwrap_or(DEFAULT_LOGIN_BANNER_WIDTH),
            profiles_width: saved
                .profiles_width
                .map(|v| (v as f32).clamp(300.0, 760.0))
                .unwrap_or(DEFAULT_PROFILES_WIDTH),
            profiles_height: saved
                .profiles_height
                .map(|v| (v as f32).clamp(280.0, 880.0))
                .unwrap_or(DEFAULT_PROFILES_HEIGHT),
            profiles_height_pinned: saved.profiles_height_pinned,
        }
    }

    fn to_saved(self) -> SavedPaneSizes {
        SavedPaneSizes {
            agent_sidebar_width: Some(self.agent_sidebar_width.round() as u32),
            agent_composer_height: Some(self.agent_composer_height.round() as u32),
            model_dropdown_height: Some(self.model_dropdown_height.round() as u32),
            model_dropdown_height_pinned: self.model_dropdown_height_pinned,
            passwords_width: Some(self.passwords_width.round() as u32),
            passwords_height: Some(self.passwords_height.round() as u32),
            passwords_height_pinned: self.passwords_height_pinned,
            downloads_width: Some(self.downloads_width.round() as u32),
            downloads_height: Some(self.downloads_height.round() as u32),
            downloads_height_pinned: self.downloads_height_pinned,
            find_bar_width: Some(self.find_bar_width.round() as u32),
            permission_width: Some(self.permission_width.round() as u32),
            login_banner_width: Some(self.login_banner_width.round() as u32),
            profiles_width: Some(self.profiles_width.round() as u32),
            profiles_height: Some(self.profiles_height.round() as u32),
            profiles_height_pinned: self.profiles_height_pinned,
        }
    }

    fn effective_agent_sidebar_width(&self, win_w: f32) -> f32 {
        let max_w = (win_w - 320.0).max(260.0);
        self.agent_sidebar_width.clamp(260.0, max_w)
    }

    fn effective_agent_composer_height(&self, win_h: f32) -> f32 {
        let max_h = (win_h * 0.48).clamp(120.0, 300.0);
        self.agent_composer_height.clamp(38.0, max_h)
    }

    fn effective_passwords_width(&self, vp_w: f32) -> f32 {
        let max_w = (vp_w - 32.0).clamp(280.0, 760.0);
        self.passwords_width.clamp(280.0, max_w)
    }

    fn effective_passwords_height(&self, vp_h: f32) -> f32 {
        let max_h = (vp_h - 28.0).clamp(240.0, 860.0);
        self.passwords_height.clamp(240.0, max_h)
    }

    fn effective_downloads_width(&self, vp_w: f32) -> f32 {
        let max_w = (vp_w - 32.0).clamp(260.0, 760.0);
        self.downloads_width.clamp(260.0, max_w)
    }

    fn effective_downloads_height(&self, vp_h: f32) -> f32 {
        let max_h = (vp_h - 28.0).clamp(180.0, 820.0);
        self.downloads_height.clamp(180.0, max_h)
    }

    fn effective_find_bar_width(&self, vp_w: f32) -> f32 {
        let max_w = (vp_w - 32.0).clamp(240.0, 720.0);
        self.find_bar_width.clamp(240.0, max_w)
    }

    fn effective_permission_width(&self, vp_w: f32) -> f32 {
        let max_w = (vp_w - 32.0).clamp(240.0, 640.0);
        self.permission_width.clamp(240.0, max_w)
    }

    fn effective_login_banner_width(&self, vp_w: f32) -> f32 {
        let max_w = (vp_w - 32.0).clamp(260.0, 680.0);
        self.login_banner_width.clamp(260.0, max_w)
    }

    fn effective_profiles_width(&self, vp_w: f32) -> f32 {
        let max_w = (vp_w - 32.0).clamp(300.0, 760.0);
        self.profiles_width.clamp(300.0, max_w)
    }

    fn effective_profiles_height(&self, vp_h: f32) -> f32 {
        let max_h = (vp_h - 28.0).clamp(280.0, 880.0);
        self.profiles_height.clamp(280.0, max_h)
    }

    fn reset(&mut self, kind: PaneResizeKind) {
        match kind {
            PaneResizeKind::AgentSidebarWidth => {
                self.agent_sidebar_width = DEFAULT_AGENT_SIDEBAR_WIDTH;
            }
            PaneResizeKind::AgentComposerHeight => {
                self.agent_composer_height = DEFAULT_AGENT_COMPOSER_HEIGHT;
            }
            PaneResizeKind::ModelDropdownHeight => {
                self.model_dropdown_height = DEFAULT_MODEL_DROPDOWN_HEIGHT;
                self.model_dropdown_height_pinned = false;
            }
            PaneResizeKind::PasswordsWidth => {
                self.passwords_width = DEFAULT_PASSWORDS_WIDTH;
            }
            PaneResizeKind::PasswordsHeight => {
                self.passwords_height = DEFAULT_PASSWORDS_HEIGHT;
                self.passwords_height_pinned = false;
            }
            PaneResizeKind::PasswordsCorner => {
                self.passwords_width = DEFAULT_PASSWORDS_WIDTH;
                self.passwords_height = DEFAULT_PASSWORDS_HEIGHT;
                self.passwords_height_pinned = false;
            }
            PaneResizeKind::DownloadsWidth => {
                self.downloads_width = DEFAULT_DOWNLOADS_WIDTH;
            }
            PaneResizeKind::DownloadsHeight => {
                self.downloads_height = DEFAULT_DOWNLOADS_HEIGHT;
                self.downloads_height_pinned = false;
            }
            PaneResizeKind::DownloadsCorner => {
                self.downloads_width = DEFAULT_DOWNLOADS_WIDTH;
                self.downloads_height = DEFAULT_DOWNLOADS_HEIGHT;
                self.downloads_height_pinned = false;
            }
            PaneResizeKind::FindBarWidth => {
                self.find_bar_width = DEFAULT_FIND_BAR_WIDTH;
            }
            PaneResizeKind::PermissionWidth => {
                self.permission_width = DEFAULT_PERMISSION_WIDTH;
            }
            PaneResizeKind::LoginBannerWidth => {
                self.login_banner_width = DEFAULT_LOGIN_BANNER_WIDTH;
            }
            PaneResizeKind::ProfilesWidth => {
                self.profiles_width = DEFAULT_PROFILES_WIDTH;
            }
            PaneResizeKind::ProfilesHeight => {
                self.profiles_height = DEFAULT_PROFILES_HEIGHT;
                self.profiles_height_pinned = false;
            }
            PaneResizeKind::ProfilesCorner => {
                self.profiles_width = DEFAULT_PROFILES_WIDTH;
                self.profiles_height = DEFAULT_PROFILES_HEIGHT;
                self.profiles_height_pinned = false;
            }
        }
    }

    fn apply_drag(
        &mut self,
        anchor: PaneResizeAnchor,
        mouse: Point<Pixels>,
        win_w: f32,
        win_h: f32,
        vp_w: f32,
        vp_h: f32,
    ) -> bool {
        let dx: f32 = (mouse.x - anchor.start_mouse.x).into();
        let dy: f32 = (mouse.y - anchor.start_mouse.y).into();
        let mut changed = false;

        fn set_f32(slot: &mut f32, next: f32) -> bool {
            if (next - *slot).abs() >= 0.5 {
                *slot = next;
                true
            } else {
                false
            }
        }

        match anchor.kind {
            PaneResizeKind::AgentSidebarWidth => {
                let max_w = (win_w - 320.0).max(260.0);
                let next = (anchor.start_width - dx).clamp(260.0, max_w);
                changed |= set_f32(&mut self.agent_sidebar_width, next);
            }
            PaneResizeKind::AgentComposerHeight => {
                let max_h = (win_h * 0.48).clamp(120.0, 300.0);
                let next = (anchor.start_height - dy).clamp(38.0, max_h);
                changed |= set_f32(&mut self.agent_composer_height, next);
            }
            PaneResizeKind::ModelDropdownHeight => {
                let next = (anchor.start_height + dy).clamp(120.0, 520.0);
                if !self.model_dropdown_height_pinned {
                    self.model_dropdown_height_pinned = true;
                    changed = true;
                }
                changed |= set_f32(&mut self.model_dropdown_height, next);
            }
            PaneResizeKind::PasswordsWidth => {
                let max_w = (vp_w - 32.0).clamp(280.0, 760.0);
                let next = (anchor.start_width - dx).clamp(280.0, max_w);
                changed |= set_f32(&mut self.passwords_width, next);
            }
            PaneResizeKind::PasswordsHeight => {
                let max_h = (vp_h - 28.0).clamp(240.0, 860.0);
                let next = (anchor.start_height + dy).clamp(240.0, max_h);
                if !self.passwords_height_pinned {
                    self.passwords_height_pinned = true;
                    changed = true;
                }
                changed |= set_f32(&mut self.passwords_height, next);
            }
            PaneResizeKind::PasswordsCorner => {
                let max_w = (vp_w - 32.0).clamp(280.0, 760.0);
                let max_h = (vp_h - 28.0).clamp(240.0, 860.0);
                let next_w = (anchor.start_width - dx).clamp(280.0, max_w);
                let next_h = (anchor.start_height + dy).clamp(240.0, max_h);
                if !self.passwords_height_pinned {
                    self.passwords_height_pinned = true;
                    changed = true;
                }
                changed |= set_f32(&mut self.passwords_width, next_w);
                changed |= set_f32(&mut self.passwords_height, next_h);
            }
            PaneResizeKind::DownloadsWidth => {
                let max_w = (vp_w - 32.0).clamp(260.0, 760.0);
                let next = (anchor.start_width - dx).clamp(260.0, max_w);
                changed |= set_f32(&mut self.downloads_width, next);
            }
            PaneResizeKind::DownloadsHeight => {
                let max_h = (vp_h - 28.0).clamp(180.0, 820.0);
                let next = (anchor.start_height + dy).clamp(180.0, max_h);
                if !self.downloads_height_pinned {
                    self.downloads_height_pinned = true;
                    changed = true;
                }
                changed |= set_f32(&mut self.downloads_height, next);
            }
            PaneResizeKind::DownloadsCorner => {
                let max_w = (vp_w - 32.0).clamp(260.0, 760.0);
                let max_h = (vp_h - 28.0).clamp(180.0, 820.0);
                let next_w = (anchor.start_width - dx).clamp(260.0, max_w);
                let next_h = (anchor.start_height + dy).clamp(180.0, max_h);
                if !self.downloads_height_pinned {
                    self.downloads_height_pinned = true;
                    changed = true;
                }
                changed |= set_f32(&mut self.downloads_width, next_w);
                changed |= set_f32(&mut self.downloads_height, next_h);
            }
            PaneResizeKind::FindBarWidth => {
                let max_w = (vp_w - 32.0).clamp(240.0, 720.0);
                let next = (anchor.start_width - dx).clamp(240.0, max_w);
                changed |= set_f32(&mut self.find_bar_width, next);
            }
            PaneResizeKind::PermissionWidth => {
                let max_w = (vp_w - 32.0).clamp(240.0, 640.0);
                let next = (anchor.start_width + dx).clamp(240.0, max_w);
                changed |= set_f32(&mut self.permission_width, next);
            }
            PaneResizeKind::LoginBannerWidth => {
                let max_w = (vp_w - 32.0).clamp(260.0, 680.0);
                let next = (anchor.start_width - dx).clamp(260.0, max_w);
                changed |= set_f32(&mut self.login_banner_width, next);
            }
            PaneResizeKind::ProfilesWidth => {
                let max_w = (vp_w - 32.0).clamp(300.0, 760.0);
                let next = (anchor.start_width - dx).clamp(300.0, max_w);
                changed |= set_f32(&mut self.profiles_width, next);
            }
            PaneResizeKind::ProfilesHeight => {
                let max_h = (vp_h - 28.0).clamp(280.0, 880.0);
                let next = (anchor.start_height + dy).clamp(280.0, max_h);
                if !self.profiles_height_pinned {
                    self.profiles_height_pinned = true;
                    changed = true;
                }
                changed |= set_f32(&mut self.profiles_height, next);
            }
            PaneResizeKind::ProfilesCorner => {
                let max_w = (vp_w - 32.0).clamp(300.0, 760.0);
                let max_h = (vp_h - 28.0).clamp(280.0, 880.0);
                let next_w = (anchor.start_width - dx).clamp(300.0, max_w);
                let next_h = (anchor.start_height + dy).clamp(280.0, max_h);
                if !self.profiles_height_pinned {
                    self.profiles_height_pinned = true;
                    changed = true;
                }
                changed |= set_f32(&mut self.profiles_width, next_w);
                changed |= set_f32(&mut self.profiles_height, next_h);
            }
        }
        changed
    }
}

pub struct SolarBrowser {
    runtime: Arc<Runtime>,
    engine: BrowserEngine,
    focus_handle: FocusHandle,
    viewport_focus: FocusHandle,
    omnibox: Entity<SolarTextInput>,
    agent_input: Entity<SolarTextInput>,
    find_input: Entity<SolarTextInput>,
    custom_name_input: Entity<SolarTextInput>,
    custom_bin_input: Entity<SolarTextInput>,
    custom_args_input: Entity<SolarTextInput>,
    provider_token_input: Entity<SolarTextInput>,
    endpoint_name_input: Entity<SolarTextInput>,
    endpoint_url_input: Entity<SolarTextInput>,
    endpoint_model_input: Entity<SolarTextInput>,
    endpoint_key_input: Entity<SolarTextInput>,
    password_user_input: Entity<SolarTextInput>,
    password_secret_input: Entity<SolarTextInput>,
    group_name_input: Entity<SolarTextInput>,
    profile_create_name_input: Entity<SolarTextInput>,
    profile_create_subtitle_input: Entity<SolarTextInput>,
    profile_edit_name_input: Entity<SolarTextInput>,
    profile_edit_subtitle_input: Entity<SolarTextInput>,
    theme_mode: ThemeMode,
    theme_pinned: bool,
    profile_registry: ProfileRegistry,
    active_profile_id: String,
    profile_settings: ProfileSettings,
    profiles_open: bool,
    profile_create_open: bool,
    profile_create_color: ProfileColor,
    profile_create_copy_providers: bool,
    profile_edit_open: bool,
    profile_edit_color: ProfileColor,
    profile_confirm_delete_id: Option<String>,
    tabs: Vec<TabInfo>,
    tab_groups: Vec<TabGroup>,
    tab_context_menu: Option<TabContextMenuState>,
    tab_drop_hint: Option<TabDropHint>,
    active_tab: Option<TabId>,
    tab_frames: HashMap<TabId, Arc<RenderImage>>,
    native_mode: bool,
    native_tabs: HashMap<TabId, NativeTabView>,
    tab_nav_caps: HashMap<TabId, (bool, bool)>,
    pending_native_navs: Vec<(TabId, String)>,
    pending_focus_active_native: bool,
    pending_native_work: Arc<AtomicBool>,
    sidebar_running_flag: Arc<AtomicBool>,
    session_save_tx: mpsc::UnboundedSender<(String, SavedSession)>,
    page_fullscreen: bool,
    pending_permission: Option<PendingPermissionPrompt>,
    permission_decisions: HashMap<(String, String), bool>,
    cef_event_tx: mpsc::UnboundedSender<CefUiEvent>,
    last_find_query: String,
    engine_status: EngineStatus,
    current_frame: Option<Arc<RenderImage>>,
    viewport_bounds: Arc<Mutex<Option<Bounds<gpui::Pixels>>>>,
    viewport_scale: Arc<Mutex<f32>>,
    bookmarks: BookmarkController,
    downloads: DownloadController,
    history: HistoryController,
    is_secondary_window: bool,
    find_bar: FindBarController,
    passwords_open: bool,
    passwords_busy: bool,
    passwords_status: Option<(String, bool)>,
    passwords_matches: Vec<StoredCredential>,
    passwords_touch_id: TouchIdAvailability,
    passwords_managers: Vec<DetectedPasswordManager>,
    autofill_banner: Option<AutofillBannerState>,
    inline_autofill: Option<InlineAutofillState>,
    cached_otp: Option<(String, String, Instant)>,
    save_login_banner: Option<PendingSaveLogin>,
    active_login_draft: Option<(String, PendingSaveLogin)>,
    active_saved_accounts: Vec<SavedAccountHint>,
    touch_id_auto_prompt: bool,
    last_auto_touch_id_prompt: Option<(String, Instant)>,
    login_banner_notice: Option<(String, bool, Instant)>,
    dismissed_autofill_hosts: HashSet<String>,
    unlocked_autofill_cache: Option<(String, StoredCredential, Instant)>,
    login_poll_in_flight: Arc<AtomicBool>,
    password_events_tx: mpsc::UnboundedSender<PasswordUiEvent>,
    sidebar: AgentSidebarState,
    pane_layout: PaneLayoutState,
    pane_resize_anchor: Option<PaneResizeAnchor>,
    pane_resize_dragging: bool,
    chat_scroll: ScrollHandle,
    thinking_tick: u64,
    run_started_at: Option<Instant>,
    copied_badge: Option<(usize, Instant)>,
    agent_events_tx: mpsc::UnboundedSender<AgentEvent>,
    agent_cancel_tx: Option<watch::Sender<bool>>,
    _pump_task: Task<()>,
}

impl SolarBrowser {
    #[allow(dead_code)]
    pub fn new(
        runtime: Arc<Runtime>,
        engine: BrowserEngine,
        forced_theme: Option<ThemeMode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let reg = ProfileRegistry::load_default();
        let pid = reg.active_id().to_owned();
        Self::new_with_boot(runtime, engine, pid, true, forced_theme, window, cx)
    }

    pub fn new_for_profile(
        runtime: Arc<Runtime>,
        engine: BrowserEngine,
        profile_id: String,
        forced_theme: Option<ThemeMode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_boot(runtime, engine, profile_id, true, forced_theme, window, cx)
    }

    pub fn new_detached(
        runtime: Arc<Runtime>,
        engine: BrowserEngine,
        profile_id: String,
        forced_theme: Option<ThemeMode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_boot(runtime, engine, profile_id, false, forced_theme, window, cx)
    }

    fn new_with_boot(
        runtime: Arc<Runtime>,
        engine: BrowserEngine,
        profile_id: String,
        should_boot: bool,
        forced_theme: Option<ThemeMode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut profile_registry = ProfileRegistry::load_default();
        let resolved_profile_id = profile_registry
            .resolve_selector(&profile_id)
            .unwrap_or_else(|| DEFAULT_PROFILE_ID.to_owned());
        if should_boot && resolved_profile_id != GUEST_PROFILE_ID {
            let _ = profile_registry.set_active(&resolved_profile_id);
        }
        let profile_settings = ProfileSettings::load_for_profile(&resolved_profile_id);
        let active_prof_color = if resolved_profile_id == GUEST_PROFILE_ID {
            ProfileColor::Slate
        } else {
            profile_registry
                .profiles()
                .iter()
                .find(|p| p.id == resolved_profile_id)
                .map(|p| p.color)
                .unwrap_or(ProfileColor::Amber)
        };
        let effective_forced = forced_theme.or(match profile_settings.theme_pref {
            ProfileThemePref::System => None,
            ProfileThemePref::Dark => Some(ThemeMode::Dark),
            ProfileThemePref::Light => Some(ThemeMode::Light),
        });
        let initial_mode =
            effective_forced.unwrap_or_else(|| ThemeMode::from_appearance(window.appearance()));
        let theme = SolarTheme::for_mode(initial_mode);
        let omnibox = cx.new(|cx| {
            SolarTextInput::new(
                "Search or enter website…",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(13.0),
                cx,
            )
        });
        let agent_input = cx.new(|cx| {
            SolarTextInput::new(
                "Ask Solar anything…",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(12.5),
                cx,
            )
        });
        let find_input = cx.new(|cx| {
            SolarTextInput::new(
                "Find in page…",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(12.0),
                cx,
            )
        });
        let custom_name_input = cx.new(|cx| {
            SolarTextInput::new(
                "Agent name (e.g. Aider, Goose)",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.5),
                cx,
            )
        });
        let custom_bin_input = cx.new(|cx| {
            SolarTextInput::new(
                "CLI binary or path (e.g. aider)",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.5),
                cx,
            )
        });
        let custom_args_input = cx.new(|cx| {
            SolarTextInput::new(
                "Args (e.g. --message {prompt})",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.5),
                cx,
            )
        });
        let provider_token_input = cx.new(|cx| {
            SolarTextInput::new(
                "Paste API key or OAuth token…",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.5),
                cx,
            )
        });
        let endpoint_name_input = cx.new(|cx| {
            SolarTextInput::new(
                "Endpoint name (e.g. LM Studio, Groq, vLLM)",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.0),
                cx,
            )
        });
        let endpoint_url_input = cx.new(|cx| {
            SolarTextInput::new(
                "Base URL (e.g. http://127.0.0.1:1234/v1)",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.0),
                cx,
            )
        });
        let endpoint_model_input = cx.new(|cx| {
            SolarTextInput::new(
                "Default model ID (e.g. llama-3.3-70b-versatile)",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.0),
                cx,
            )
        });
        let endpoint_key_input = cx.new(|cx| {
            SolarTextInput::new(
                "API key (optional — blank for local or $ENV_VAR)",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.0),
                cx,
            )
        });
        let password_user_input = cx.new(|cx| {
            SolarTextInput::new(
                "Username or email",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.5),
                cx,
            )
        });
        let password_secret_input = cx.new(|cx| {
            SolarTextInput::new(
                "Password",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.5),
                cx,
            )
            .with_masked(true)
        });
        let group_name_input = cx.new(|cx| {
            SolarTextInput::new(
                "Group name…",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(12.0),
                cx,
            )
        });
        let profile_create_name_input = cx.new(|cx| {
            SolarTextInput::new(
                "Profile name (e.g. Work, Client A)",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.5),
                cx,
            )
        });
        let profile_create_subtitle_input = cx.new(|cx| {
            SolarTextInput::new(
                "Label or note (optional)",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.5),
                cx,
            )
        });
        let profile_edit_name_input = cx.new(|cx| {
            SolarTextInput::new(
                "Profile name",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.5),
                cx,
            )
        });
        let profile_edit_subtitle_input = cx.new(|cx| {
            SolarTextInput::new(
                "Label or note",
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.selection_bg,
                px(11.5),
                cx,
            )
        });

        cx.observe_window_appearance(window, |this, window, cx| {
            if !this.theme_pinned {
                let next = ThemeMode::from_appearance(window.appearance());
                if this.theme_mode != next {
                    this.apply_theme_mode(next, cx);
                }
            }
        })
        .detach();

        cx.subscribe(&omnibox, |this, _, event: &TextInputEvent, cx| {
            if let TextInputEvent::Submitted(raw) = event {
                this.navigate_to(raw.clone(), cx);
            }
        })
        .detach();

        cx.subscribe(&agent_input, |this, _, event: &TextInputEvent, cx| {
            if let TextInputEvent::Submitted(prompt) = event {
                let trimmed = prompt.trim().to_owned();
                if !trimmed.is_empty() {
                    this.agent_input.update(cx, |input, cx| input.clear(cx));
                    this.start_agent_run(trimmed, cx);
                }
            }
        })
        .detach();

        cx.subscribe(&find_input, |this, _, event: &TextInputEvent, cx| match event {
            TextInputEvent::Changed(query) => {
                this.find_bar.set_query(query.clone());
                this.run_find_in_page(false, cx);
            }
            TextInputEvent::Submitted(query) => {
                this.find_bar.set_query(query.clone());
                this.run_find_in_page(false, cx);
            }
            TextInputEvent::Cancelled => {
                this.close_find_bar(cx);
            }
        })
        .detach();

        cx.subscribe(&custom_args_input, |this, _, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Submitted(_)) {
                this.save_custom_cli_agent(None, cx);
            }
        })
        .detach();

        cx.subscribe(&provider_token_input, |this, _, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Submitted(_)) {
                this.save_editing_provider_token(cx);
            } else if matches!(event, TextInputEvent::Cancelled) {
                this.sidebar.editing_token_provider = None;
                cx.notify();
            }
        })
        .detach();

        cx.subscribe(&endpoint_key_input, |this, _, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Submitted(_)) {
                this.save_custom_endpoint(None, cx);
            }
        })
        .detach();

        cx.subscribe(&password_secret_input, |this, _, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Submitted(_)) {
                this.trigger_save_keychain_credential(cx);
            } else if matches!(event, TextInputEvent::Cancelled) {
                this.close_passwords_panel(cx);
            }
        })
        .detach();

        cx.subscribe(&password_user_input, |this, _, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Cancelled) {
                this.close_passwords_panel(cx);
            }
        })
        .detach();

        cx.subscribe(&group_name_input, |this, _, event: &TextInputEvent, cx| match event {
            TextInputEvent::Changed(name) => {
                if let Some(TabContextMenuState {
                    target: TabMenuTarget::Group(gid),
                    ..
                }) = this.tab_context_menu
                    && let Some(group) = this.tab_groups.iter_mut().find(|g| g.id == gid)
                {
                    group.name = name.clone();
                    this.persist_session();
                    cx.notify();
                }
            }
            TextInputEvent::Submitted(_) | TextInputEvent::Cancelled => {
                this.tab_context_menu = None;
                cx.notify();
            }
        })
        .detach();

        // Boot out-of-process Chromium Host in background on Tokio ONLY when not running native CEF 158
        let native_mode = cef_runtime::is_cef_initialized();
        let initial_dark = initial_mode == ThemeMode::Dark;
        let initial_scale = (window.scale_factor() as f64).clamp(1.0, 2.0);
        if native_mode {
            cef_runtime::set_app_appearance(initial_dark);
        } else {
            let scheme_engine = engine.clone();
            if should_boot {
                let boot_engine = engine.clone();
                runtime.spawn(async move {
                    boot_engine.set_color_scheme(initial_dark).await;
                    let cfg = ChromiumConfig {
                        device_scale_factor: initial_scale,
                        ..ChromiumConfig::default()
                    };
                    let _ = boot_engine.boot(cfg).await;
                });
            } else {
                runtime.spawn(async move {
                    scheme_engine.set_color_scheme(initial_dark).await;
                });
            }
        }

        let (agent_events_tx, mut agent_events_rx) = mpsc::unbounded_channel::<AgentEvent>();
        let (password_events_tx, mut password_events_rx) =
            mpsc::unbounded_channel::<PasswordUiEvent>();
        let (cef_event_tx, mut cef_event_rx) = mpsc::unbounded_channel::<CefUiEvent>();
        let (session_save_tx, mut session_save_rx) =
            mpsc::unbounded_channel::<(String, SavedSession)>();
        runtime.spawn(async move {
            while let Some((first_pid, first_snap)) = session_save_rx.recv().await {
                let mut pending = HashMap::new();
                pending.insert(first_pid, first_snap);
                while let Ok((next_pid, next_snap)) = session_save_rx.try_recv() {
                    pending.insert(next_pid, next_snap);
                }
                let _ = tokio::task::spawn_blocking(move || {
                    for (pid, snap) in pending {
                        snap.save_for_profile(&pid);
                    }
                })
                .await;
            }
        });
        let pending_native_work = Arc::new(AtomicBool::new(false));
        let pending_native_work_for_pump = Arc::clone(&pending_native_work);
        let sidebar_running_flag = Arc::new(AtomicBool::new(false));
        let sidebar_running_for_pump = Arc::clone(&sidebar_running_flag);
        let mut native_cmd_rx = if native_mode && should_boot {
            Some(runtime.block_on(engine.register_native_command_sink()))
        } else {
            None
        };
        let mut frame_rx = engine.subscribe_frames();
        let mut download_rx = engine.subscribe_downloads();
        let poll_engine = engine.clone();
        let poll_runtime = Arc::clone(&runtime);
        let viewport_bounds: Arc<Mutex<Option<Bounds<gpui::Pixels>>>> = Arc::new(Mutex::new(None));
        let viewport_scale: Arc<Mutex<f32>> = Arc::new(Mutex::new(2.0));
        let bounds_for_pump = Arc::clone(&viewport_bounds);
        let scale_for_pump = Arc::clone(&viewport_scale);

        // Background pump bridging CEF UI events, pending native tab mounts, downloads,
        // AgentEvents (and legacy CDP frames when not in native mode) into GPUI.
        let pump_task = cx.spawn_in(window, async move |this, cx| {
            let mut tick: u64 = 0;
            let poll_interval = if cfg!(target_os = "windows") {
                Duration::from_millis(16)
            } else {
                Duration::from_millis(8)
            };
            let status_period: u64 = if native_mode { 240 } else { 18 };
            let mut last_pumped_metrics: Option<(u32, u32, u32)> = None;
            loop {
                cx.background_executor().timer(poll_interval).await;
                tick = tick.wrapping_add(1);

                // 1. Check latest BGRA frame from legacy CDP screencast (or Windows/Linux CEF OSR)
                let mut next_frame: Option<Option<Arc<RenderImage>>> = None;
                if !native_mode && frame_rx.has_changed().unwrap_or(false) {
                    let latest = frame_rx.borrow_and_update().clone();
                    next_frame = Some(
                        latest
                            .as_deref()
                            .and_then(viewport_frame_to_render_image),
                    );
                }
                #[cfg(any(target_os = "windows", target_os = "linux"))]
                let osr_viewport_metrics = if native_mode {
                    let size_opt = bounds_for_pump.lock().ok().and_then(|g| *g).map(|b| {
                        let w: f32 = b.size.width.into();
                        let h: f32 = b.size.height.into();
                        (w.round().max(320.0) as u32, h.round().max(240.0) as u32)
                    });
                    let scale = scale_for_pump
                        .lock()
                        .ok()
                        .map(|g| (*g).clamp(1.0, 3.0))
                        .unwrap_or(1.0);
                    size_opt.map(|(w, h)| (w, h, scale))
                } else {
                    None
                };
                #[cfg(any(target_os = "windows", target_os = "linux"))]
                let osr_metrics_changed = osr_viewport_metrics.is_some_and(|(w, h, scale)| {
                    let key = (w, h, (scale * 100.0).round() as u32);
                    if last_pumped_metrics != Some(key) {
                        last_pumped_metrics = Some(key);
                        true
                    } else {
                        false
                    }
                });
                #[cfg(not(any(target_os = "windows", target_os = "linux")))]
                let osr_metrics_changed = {
                    let _ = &mut last_pumped_metrics;
                    false
                };

                // 2. Drain pending AgentEvents, CefUiEvents, NativeCommands & DownloadEvents
                let mut drained_events = Vec::new();
                while let Ok(ev) = agent_events_rx.try_recv() {
                    drained_events.push(ev);
                }
                let mut drained_cef = Vec::new();
                while let Ok(ev) = cef_event_rx.try_recv() {
                    drained_cef.push(ev);
                }
                let mut drained_cmds = Vec::new();
                if let Some(cmd_rx) = native_cmd_rx.as_mut() {
                    while let Ok(cmd) = cmd_rx.try_recv() {
                        drained_cmds.push(cmd);
                    }
                }
                let mut drained_downloads = Vec::new();
                while let Ok(dl) = download_rx.try_recv() {
                    drained_downloads.push(dl);
                }
                let mut drained_passwords = Vec::new();
                while let Ok(pw) = password_events_rx.try_recv() {
                    drained_passwords.push(pw);
                }

                // 3. Periodically refresh status (and tabs/resize in legacy CDP mode)
                let periodic = if tick % status_period == 0 {
                    let eng = poll_engine.clone();
                    let check_health = !native_mode && tick % 540 == 0;
                    let vp_size = if !native_mode {
                        bounds_for_pump.lock().ok().and_then(|g| *g).map(|b| {
                            let w: f32 = b.size.width.into();
                            let h: f32 = b.size.height.into();
                            (w.round().max(360.0) as u32, h.round().max(240.0) as u32)
                        })
                    } else {
                        None
                    };
                    let scale = scale_for_pump
                        .lock()
                        .ok()
                        .map(|g| (*g).clamp(1.0, 2.0) as f64)
                        .unwrap_or(2.0);
                    let handle = poll_runtime.spawn(async move {
                        if check_health {
                            let _ = eng.check_host_health_and_recover().await;
                        }
                        if let Some((w, h)) = vp_size {
                            eng.resize_viewport_scaled(w, h, scale).await;
                        }
                        let (tabs, active) = if native_mode {
                            (Vec::new(), None)
                        } else {
                            eng.tabs().await
                        };
                        let status = eng.status().await;
                        (tabs, active, status)
                    });
                    handle.await.ok()
                } else {
                    None
                };

                let animate_tick = tick % 18 == 0;
                let has_osr_frame = cef_runtime::has_osr_frame_ready();
                let has_native_work = pending_native_work_for_pump.load(Ordering::Acquire);
                let is_agent_running = sidebar_running_for_pump.load(Ordering::Relaxed);
                let login_poll_due = tick == 1 || tick % 45 == 0;
                if next_frame.is_none()
                    && drained_events.is_empty()
                    && drained_cef.is_empty()
                    && drained_cmds.is_empty()
                    && drained_downloads.is_empty()
                    && drained_passwords.is_empty()
                    && periodic.is_none()
                    && !has_osr_frame
                    && !osr_metrics_changed
                    && !has_native_work
                    && !(animate_tick && is_agent_running)
                    && !login_poll_due
                {
                    continue;
                }

                let updated = this.update_in(cx, |this, window, cx| {
                    let mut dirty = false;
                    if !drained_cmds.is_empty() {
                        for cmd in drained_cmds {
                            this.apply_native_command(cmd, window, cx);
                        }
                        dirty = true;
                    }
                    if this.native_mode
                        && (!this.pending_native_navs.is_empty() || this.pending_focus_active_native)
                    {
                        this.drain_pending_native_navs(window, cx);
                        dirty = true;
                    }
                    #[cfg(any(target_os = "windows", target_os = "linux"))]
                    if this.native_mode {
                        if let Some(aid) = this.active_tab
                            && let Some((w, h, scale)) = osr_viewport_metrics
                        {
                            let scale_key = (scale * 100.0).round() as u32;
                            if let Some(ntv) = this.native_tabs.get_mut(&aid)
                                && ntv.last_size != (w, h, scale_key)
                            {
                                ntv.last_size = (w, h, scale_key);
                                cef_runtime::tab_resize_osr(aid, w, h, scale);
                            }
                        }
                        for (tid, img_arc) in cef_runtime::take_ready_osr_images() {
                            if this.tabs.iter().any(|t| t.id == tid) {
                                if this.active_tab == Some(tid) {
                                    this.current_frame = Some(Arc::clone(&img_arc));
                                    dirty = true;
                                }
                                if let Some(prev) = this.tab_frames.insert(tid, img_arc) {
                                    cx.drop_image(prev, None);
                                }
                            } else {
                                cx.drop_image(img_arc, None);
                            }
                        }
                    }
                    if !drained_cef.is_empty() {
                        for ev in drained_cef {
                            this.apply_cef_event(ev, window, cx);
                        }
                        dirty = true;
                    }
                    if let Some(frame_opt) = next_frame {
                        if let Some(prev) = std::mem::replace(&mut this.current_frame, frame_opt) {
                            cx.drop_image(prev, None);
                        }
                        dirty = true;
                    }
                    if let Some((tabs, active, status)) = periodic {
                        this.engine_status = status;
                        if !this.native_mode {
                            let prev_url = this.current_active_tab().map(|t| t.url.clone());
                            let active_tab_changed = this.active_tab != active;
                            this.tabs = tabs;
                            this.active_tab = active;
                            let new_url = this.current_active_tab().map(|t| t.url.clone());
                            let url_changed = active_tab_changed || prev_url != new_url;
                            if url_changed
                                && let Some(tab) = this.current_active_tab()
                            {
                                let display_url = if tab.url == "solar://newtab" {
                                    String::new()
                                } else {
                                    tab.url.clone()
                                };
                                this.omnibox
                                    .update(cx, |input, cx| input.set_text(display_url, cx));
                            }
                        }
                        dirty = true;
                    }
                    if !drained_events.is_empty() {
                        for ev in drained_events {
                            this.apply_agent_event(ev);
                        }
                        dirty = true;
                    }
                    if !drained_downloads.is_empty() {
                        for dl in drained_downloads {
                            this.downloads.apply_event(dl);
                        }
                        dirty = true;
                    }
                    if !drained_passwords.is_empty() {
                        for ev in drained_passwords {
                            match ev {
                                PasswordUiEvent::AutofillFinished {
                                    status,
                                    is_error,
                                    matches,
                                    cache_host,
                                } => {
                                    this.passwords_busy = false;
                                    this.passwords_status = Some((status.clone(), is_error));
                                    if let Some(ch) = cache_host
                                        && let Some(first) = matches.first()
                                    {
                                        if let Some(ref otp_code) = first.otp {
                                            this.cached_otp =
                                                Some((ch.clone(), otp_code.clone(), Instant::now()));
                                        }
                                        this.unlocked_autofill_cache =
                                            Some((ch, first.clone(), Instant::now()));
                                    }
                                    if !is_error {
                                        this.inline_autofill = None;
                                    }
                                    if !this.passwords_open {
                                        this.autofill_banner = None;
                                        if matches.is_empty() && !is_error {
                                            this.passwords_open = true;
                                            this.passwords_touch_id = check_touch_id_availability();
                                            this.passwords_managers = detect_available_managers();
                                        } else {
                                            this.login_banner_notice =
                                                Some((status, is_error, Instant::now()));
                                        }
                                    }
                                    this.passwords_matches = matches;
                                }
                                PasswordUiEvent::SaveFinished { status, is_error } => {
                                    this.passwords_busy = false;
                                    this.passwords_status = Some((status, is_error));
                                    if !is_error {
                                        this.password_secret_input.update(cx, |i, cx| i.clear(cx));
                                        this.password_user_input.update(cx, |i, cx| i.clear(cx));
                                    }
                                }
                                PasswordUiEvent::BannerSaveFinished { status, is_error } => {
                                    this.passwords_busy = false;
                                    if !is_error {
                                        this.save_login_banner = None;
                                    }
                                    this.login_banner_notice =
                                        Some((status, is_error, Instant::now()));
                                }
                                PasswordUiEvent::LoginFormDetected {
                                    host,
                                    url,
                                    has_user_input,
                                    has_pass_input,
                                    saved_accounts,
                                } => {
                                    this.active_saved_accounts = saved_accounts.clone();
                                    this.handle_login_form_detected(
                                        host,
                                        url,
                                        has_user_input,
                                        has_pass_input,
                                        saved_accounts,
                                    );
                                }
                                PasswordUiEvent::LoginInputFocused {
                                    host,
                                    url,
                                    field_kind,
                                    rect,
                                    saved_accounts,
                                } => {
                                    this.active_saved_accounts = saved_accounts.clone();
                                    this.inline_autofill = Some(InlineAutofillState {
                                        host: host.clone(),
                                        url,
                                        field_kind,
                                        rect,
                                        saved_accounts: saved_accounts.clone(),
                                    });
                                    if !saved_accounts.is_empty()
                                        && this.touch_id_auto_prompt
                                        && !this.passwords_busy
                                        && !this.passwords_open
                                        && !this.dismissed_autofill_hosts.contains(&host)
                                    {
                                        let cooled_down = this
                                            .last_auto_touch_id_prompt
                                            .as_ref()
                                            .map(|(h, at)| {
                                                h != &host || at.elapsed() >= Duration::from_secs(25)
                                            })
                                            .unwrap_or(true);
                                        if cooled_down {
                                            this.last_auto_touch_id_prompt =
                                                Some((host, Instant::now()));
                                            this.trigger_touch_id_autofill(cx);
                                        }
                                    }
                                }
                                PasswordUiEvent::LoginInputBlurred => {
                                    if !this.passwords_busy {
                                        this.inline_autofill = None;
                                    }
                                }
                                PasswordUiEvent::DraftUpdated {
                                    host,
                                    url,
                                    username,
                                    password,
                                } => {
                                    if !host.is_empty() && !password.is_empty() {
                                        this.active_login_draft = Some((
                                            url,
                                            PendingSaveLogin {
                                                host,
                                                username,
                                                password,
                                            },
                                        ));
                                    }
                                }
                                PasswordUiEvent::CredentialsSubmitted {
                                    host,
                                    username,
                                    password,
                                } => {
                                    this.active_login_draft = None;
                                    this.autofill_banner = None;
                                    if !host.is_empty() && !password.is_empty() {
                                        this.save_login_banner = Some(PendingSaveLogin {
                                            host,
                                            username,
                                            password,
                                        });
                                    }
                                }
                            }
                        }
                        dirty = true;
                    }
                    if animate_tick {
                        if let Some((_, _, at)) = this.login_banner_notice.as_ref()
                            && at.elapsed() >= Duration::from_secs(4)
                        {
                            this.login_banner_notice = None;
                            dirty = true;
                        }
                        if let Some((_, _, at)) = this.unlocked_autofill_cache.as_ref()
                            && at.elapsed() >= Duration::from_secs(120)
                        {
                            this.unlocked_autofill_cache = None;
                        }
                    }
                    if tick == 1 {
                        this.discover_models_for_active_target(false, cx);
                        this.sync_agent_status_to_engine();
                    }
                    if tick % 45 == 0 {
                        this.maybe_poll_login_form();
                    }
                    if animate_tick && this.sidebar.running {
                        this.thinking_tick = this.thinking_tick.wrapping_add(1);
                        dirty = true;
                    }
                    if dirty {
                        cx.notify();
                    }
                });

                if updated.is_err() {
                    break;
                }
            }
        });

        let (initial_tabs, initial_active) = if native_mode && !should_boot {
            let fresh = TabInfo {
                id: TabId::new(),
                title: "Start Page".into(),
                url: "solar://newtab".into(),
                is_loading: false,
                lifecycle: TabLifecycle::Active,
                target_id: None,
                session_id: None,
                last_active_at: Utc::now(),
                pinned: false,
                muted: false,
                color: None,
                group_id: None,
            };
            let id = fresh.id;
            (vec![fresh], Some(id))
        } else {
            runtime.block_on(engine.tabs())
        };
        let initial_status = runtime.block_on(engine.status());

        Self {
            runtime,
            engine,
            focus_handle: cx.focus_handle(),
            viewport_focus: cx.focus_handle(),
            omnibox,
            agent_input,
            find_input,
            custom_name_input,
            custom_bin_input,
            custom_args_input,
            provider_token_input,
            endpoint_name_input,
            endpoint_url_input,
            endpoint_model_input,
            endpoint_key_input,
            password_user_input,
            password_secret_input,
            group_name_input,
            profile_create_name_input,
            profile_create_subtitle_input,
            profile_edit_name_input,
            profile_edit_subtitle_input,
            theme_mode: initial_mode,
            theme_pinned: effective_forced.is_some(),
            profile_registry,
            active_profile_id: resolved_profile_id.clone(),
            profile_settings: profile_settings.clone(),
            profiles_open: false,
            profile_create_open: false,
            profile_create_color: ProfileColor::Blue,
            profile_create_copy_providers: true,
            profile_edit_open: false,
            profile_edit_color: active_prof_color,
            profile_confirm_delete_id: None,
            tabs: initial_tabs,
            tab_groups: Vec::new(),
            tab_context_menu: None,
            tab_drop_hint: None,
            active_tab: initial_active,
            tab_frames: HashMap::new(),
            native_mode,
            native_tabs: HashMap::new(),
            tab_nav_caps: HashMap::new(),
            pending_native_navs: Vec::new(),
            pending_focus_active_native: false,
            pending_native_work,
            sidebar_running_flag,
            session_save_tx,
            page_fullscreen: false,
            pending_permission: None,
            permission_decisions: HashMap::new(),
            cef_event_tx,
            last_find_query: String::new(),
            engine_status: initial_status,
            current_frame: None,
            viewport_bounds,
            viewport_scale,
            bookmarks: {
                let mut bm = BookmarkController::load_for_profile(&resolved_profile_id);
                bm.bar_visible = profile_settings.bookmarks_bar_visible;
                bm
            },
            downloads: DownloadController::default(),
            history: HistoryController::load_for_profile(&resolved_profile_id),
            is_secondary_window: !should_boot,
            find_bar: FindBarController::default(),
            passwords_open: false,
            passwords_busy: false,
            passwords_status: None,
            passwords_matches: Vec::new(),
            passwords_touch_id: check_touch_id_availability(),
            passwords_managers: detect_available_managers(),
            autofill_banner: None,
            inline_autofill: None,
            cached_otp: None,
            save_login_banner: None,
            active_login_draft: None,
            active_saved_accounts: Vec::new(),
            touch_id_auto_prompt: profile_settings.touch_id_auto_prompt,
            last_auto_touch_id_prompt: None,
            login_banner_notice: None,
            dismissed_autofill_hosts: HashSet::new(),
            unlocked_autofill_cache: None,
            login_poll_in_flight: Arc::new(AtomicBool::new(false)),
            password_events_tx,
            sidebar: AgentSidebarState::load_for_profile(
                &resolved_profile_id,
                Some(&profile_settings),
            ),
            pane_layout: if should_boot && resolved_profile_id != GUEST_PROFILE_ID {
                PaneLayoutState::from_saved(
                    &SavedSession::load_for_profile(&resolved_profile_id).pane_sizes,
                )
            } else {
                PaneLayoutState::default()
            },
            pane_resize_anchor: None,
            pane_resize_dragging: false,
            chat_scroll: ScrollHandle::new(),
            thinking_tick: 0,
            run_started_at: None,
            copied_badge: None,
            agent_events_tx,
            agent_cancel_tx: None,
            _pump_task: pump_task,
        }
    }

    pub fn open_initial_url(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate_to(url, cx);
        if self.native_mode {
            self.drain_pending_native_navs(window, cx);
        }
    }

    pub fn open_initial_panel(&mut self, panel: &str) {
        match panel.trim().to_ascii_lowercase().as_str() {
            "launcher" => {
                self.sidebar.open = true;
                self.sidebar.launcher_open = true;
            }
            "providers" => {
                self.sidebar.open = true;
                self.sidebar.providers_open = true;
            }
            "swarm" => {
                self.sidebar.open = true;
                self.sidebar.swarm_open = true;
            }
            "settings" => {
                self.sidebar.open = true;
                self.sidebar.settings_open = true;
            }
            _ => {}
        }
    }

    pub fn restore_saved_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_secondary_window || !self.native_mode {
            return;
        }
        let session = SavedSession::load_for_profile(&self.active_profile_id);
        self.pane_layout = PaneLayoutState::from_saved(&session.pane_sizes);
        if !self.profile_settings.startup_restore_session
            || self.active_profile_id == GUEST_PROFILE_ID
        {
            let home = self.profile_settings.home_url.trim().to_owned();
            if !home.is_empty() && home != "solar://newtab" {
                self.navigate_to(home, cx);
                self.drain_pending_native_navs(window, cx);
            }
            return;
        }
        if session.tabs.is_empty() {
            return;
        }
        let has_real_tab = session.tabs.iter().any(|t| t.url != "solar://newtab");
        if !has_real_tab {
            return;
        }
        let mut restored_tabs = Vec::with_capacity(session.tabs.len());
        let active_idx = session.active_index.min(session.tabs.len().saturating_sub(1));
        let mut active_id = None;
        for (idx, entry) in session.tabs.iter().enumerate() {
            let tid = TabId::new();
            let is_active = idx == active_idx;
            if is_active {
                active_id = Some(tid);
                if entry.url != "solar://newtab" {
                    self.pending_native_navs.push((tid, entry.url.clone()));
                    self.pending_native_work.store(true, Ordering::Release);
                }
            }
            restored_tabs.push(TabInfo {
                id: tid,
                title: if entry.title.trim().is_empty() {
                    if entry.url == "solar://newtab" {
                        "Start Page".into()
                    } else {
                        entry.url.clone()
                    }
                } else {
                    entry.title.clone()
                },
                url: entry.url.clone(),
                is_loading: is_active && entry.url != "solar://newtab",
                lifecycle: if is_active {
                    TabLifecycle::Active
                } else {
                    TabLifecycle::Background
                },
                target_id: None,
                session_id: None,
                last_active_at: Utc::now(),
                pinned: entry.pinned,
                muted: entry.muted,
                color: entry.color,
                group_id: if entry.pinned { None } else { entry.group_id },
            });
        }
        self.tabs = restored_tabs;
        self.tab_groups = session.groups;
        self.normalize_tabs();
        self.active_tab = active_id;
        let display = self
            .current_active_tab()
            .map(|t| {
                if t.url == "solar://newtab" {
                    String::new()
                } else {
                    t.url.clone()
                }
            })
            .unwrap_or_default();
        self.omnibox
            .update(cx, |input, cx| input.set_text(display, cx));
        self.sync_native_tabs_to_engine();
        self.drain_pending_native_navs(window, cx);
        cx.notify();
    }

    fn persist_session(&self) {
        if self.is_secondary_window || self.active_profile_id == GUEST_PROFILE_ID {
            return;
        }
        let snapshot = SavedSession::from_tab_infos(&self.tabs, &self.tab_groups, self.active_tab)
            .with_pane_sizes(self.pane_layout.to_saved());
        let _ = self
            .session_save_tx
            .send((self.active_profile_id.clone(), snapshot));
    }

    #[cfg(any(target_os = "windows", target_os = "linux"))]
    fn current_osr_viewport_metrics(&self) -> Option<(u32, u32, f32)> {
        let size_opt = self.viewport_bounds.lock().ok().and_then(|g| *g).map(|b| {
            let w: f32 = b.size.width.into();
            let h: f32 = b.size.height.into();
            (w.round().max(320.0) as u32, h.round().max(240.0) as u32)
        });
        let scale = self
            .viewport_scale
            .lock()
            .ok()
            .map(|g| (*g).clamp(1.0, 3.0))
            .unwrap_or(1.0);
        size_opt.map(|(w, h)| (w, h, scale))
    }

    fn theme(&self) -> SolarTheme {
        SolarTheme::for_mode(self.theme_mode)
    }

    fn current_active_tab(&self) -> Option<&TabInfo> {
        let active_id = self.active_tab?;
        self.tabs.iter().find(|t| t.id == active_id)
    }

    fn is_on_start_page(&self) -> bool {
        self.current_active_tab()
            .map(|t| t.url == "solar://newtab")
            .unwrap_or(true)
    }

    fn apply_agent_event(&mut self, ev: AgentEvent) {
        match ev {
            AgentEvent::Status { message } => {
                self.sidebar.active_mut().items.push(ThreadItem::Notice {
                    text: message,
                    is_error: false,
                });
            }
            AgentEvent::ToolInvoked {
                step,
                name,
                input_preview,
            } => {
                let trace_entry = if input_preview.is_empty() {
                    name.clone()
                } else {
                    format!("{name}: {input_preview}")
                };
                if self.sidebar.active_run_tools.len() < 16 {
                    self.sidebar.active_run_tools.push(trace_entry);
                }
                self.sidebar.active_mut().items.push(ThreadItem::Tool {
                    step,
                    name,
                    input_preview,
                    output_preview: None,
                    ok: None,
                });
            }
            AgentEvent::ToolCompleted {
                step,
                name,
                output_preview,
                ok,
            } => {
                let items = &mut self.sidebar.active_mut().items;
                if let Some(ThreadItem::Tool {
                    output_preview: out,
                    ok: status,
                    ..
                }) = items.iter_mut().rev().find(|item| {
                    matches!(item, ThreadItem::Tool { step: s, name: n, output_preview: None, .. } if *s == step && *n == name)
                }) {
                    *out = Some(output_preview);
                    *status = Some(ok);
                } else {
                    items.push(ThreadItem::Tool {
                        step,
                        name,
                        input_preview: String::new(),
                        output_preview: Some(output_preview),
                        ok: Some(ok),
                    });
                }
            }
            AgentEvent::SwarmNodeUpdated {
                node_id,
                parent_id,
                role,
                tier,
                status,
                summary,
                elapsed_ms,
            } => {
                let (profile_name, hierarchy_label) = match &self.sidebar.active().config.harness {
                    HarnessKind::Swarm(cfg) => {
                        (cfg.name.clone(), cfg.hierarchy.label().to_owned())
                    }
                    _ => ("Swarm".into(), "Hierarchy".into()),
                };
                let items = &mut self.sidebar.active_mut().items;
                let update = SwarmNodeState {
                    node_id: node_id.clone(),
                    parent_id,
                    role,
                    tier,
                    status,
                    summary,
                    elapsed_ms,
                };
                // Find the swarm board for the current run (after the last User message).
                let last_user_pos = items
                    .iter()
                    .rposition(|i| matches!(i, ThreadItem::User { .. }))
                    .unwrap_or(0);
                if let Some(ThreadItem::SwarmBoard { nodes, .. }) = items[last_user_pos..]
                    .iter_mut()
                    .find(|i| matches!(i, ThreadItem::SwarmBoard { .. }))
                {
                    if let Some(existing) = nodes.iter_mut().find(|n| n.node_id == node_id) {
                        *existing = update;
                    } else {
                        nodes.push(update);
                    }
                } else {
                    let insert_at = (last_user_pos + 1).min(items.len());
                    items.insert(
                        insert_at,
                        ThreadItem::SwarmBoard {
                            profile_name,
                            hierarchy_label,
                            nodes: vec![update],
                        },
                    );
                }
                self.chat_scroll.scroll_to_bottom();
            }
            AgentEvent::MeterUpdated(meter) => {
                self.sidebar.active_mut().meter = meter;
            }
            AgentEvent::TranscriptPath(path) => {
                self.sidebar.active_mut().transcript_path = Some(path);
            }
            AgentEvent::AssistantDelta { text } => {
                let prompt = self.sidebar.active_run_prompt.clone();
                let tools = self.sidebar.active_run_tools.clone();
                let elapsed_ms = self
                    .run_started_at
                    .map(|s| s.elapsed().as_millis() as u64)
                    .unwrap_or(0);
                let items = &mut self.sidebar.active_mut().items;
                if let Some(ThreadItem::Assistant {
                    text: existing,
                    timestamp,
                    tool_trace,
                    elapsed_ms: item_elapsed,
                    ..
                }) = items.last_mut()
                {
                    existing.push_str(&text);
                    *timestamp = Utc::now();
                    *tool_trace = tools;
                    *item_elapsed = elapsed_ms;
                } else {
                    items.push(ThreadItem::Assistant {
                        text,
                        timestamp: Utc::now(),
                        prompt,
                        rating: None,
                        feedback_reason: None,
                        feedback_tags_open: false,
                        tool_trace: tools,
                        elapsed_ms,
                    });
                }
                self.chat_scroll.scroll_to_bottom();
            }
            AgentEvent::AssistantMessage { text, timestamp } => {
                let prompt = self.sidebar.active_run_prompt.clone();
                let tools = self.sidebar.active_run_tools.clone();
                let elapsed_ms = self
                    .run_started_at
                    .map(|s| s.elapsed().as_millis() as u64)
                    .unwrap_or(0);
                self.sidebar
                    .active_mut()
                    .items
                    .push(ThreadItem::Assistant {
                        text,
                        timestamp,
                        prompt,
                        rating: None,
                        feedback_reason: None,
                        feedback_tags_open: false,
                        tool_trace: tools,
                        elapsed_ms,
                    });
                self.chat_scroll.scroll_to_bottom();
            }
            AgentEvent::Finished { meter } => {
                let elapsed = meter.elapsed_ms;
                let tools = self.sidebar.active_run_tools.clone();
                let thread = self.sidebar.active_mut();
                thread.meter = meter;
                if let Some(ThreadItem::Assistant {
                    elapsed_ms,
                    tool_trace,
                    ..
                }) = thread
                    .items
                    .iter_mut()
                    .rev()
                    .find(|i| matches!(i, ThreadItem::Assistant { .. }))
                {
                    if elapsed > 0 {
                        *elapsed_ms = elapsed;
                    }
                    if tool_trace.is_empty() {
                        *tool_trace = tools;
                    }
                }
                self.sidebar.running = false;
                self.run_started_at = None;
                self.agent_cancel_tx = None;
                self.chat_scroll.scroll_to_bottom();
            }
            AgentEvent::Error(err) => {
                self.sidebar.active_mut().items.push(ThreadItem::Notice {
                    text: err,
                    is_error: true,
                });
                self.sidebar.running = false;
                self.run_started_at = None;
                self.agent_cancel_tx = None;
                self.chat_scroll.scroll_to_bottom();
            }
        }
        self.sync_agent_status_to_engine();
    }

    fn sync_agent_status_to_engine(&self) {
        self.sidebar_running_flag
            .store(self.sidebar.running, Ordering::Relaxed);
        if self.is_secondary_window {
            return;
        }
        let th = self.sidebar.active();
        let last_swarm_nodes: Vec<serde_json::Value> = th
            .items
            .iter()
            .rev()
            .find_map(|i| match i {
                ThreadItem::SwarmBoard { nodes, .. } => Some(nodes),
                _ => None,
            })
            .map(|nodes| {
                nodes
                    .iter()
                    .map(|n| {
                        serde_json::json!({
                            "id": n.node_id,
                            "role": n.role,
                            "tier": n.tier.label(),
                            "status": n.status.label(),
                            "summary": n.summary,
                            "elapsed_ms": n.elapsed_ms,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let last_prompt = th.items.iter().rev().find_map(|i| match i {
            ThreadItem::User { text, .. } => Some(text.clone()),
            _ => None,
        });
        let last_assistant = th.items.iter().rev().find_map(|i| match i {
            ThreadItem::Assistant {
                text,
                rating,
                feedback_reason,
                elapsed_ms,
                tool_trace,
                ..
            } => Some(serde_json::json!({
                "text": text,
                "rating": rating.map(|r| match r {
                    FeedbackRating::Up => "up",
                    FeedbackRating::Down => "down",
                }),
                "reason": feedback_reason,
                "elapsed_ms": elapsed_ms,
                "tool_trace": tool_trace,
            })),
            _ => None,
        });
        let last_error = th.items.iter().rev().find_map(|i| match i {
            ThreadItem::Notice {
                text,
                is_error: true,
            } => Some(text.clone()),
            _ => None,
        });
        let fs = self.sidebar.feedback_store.stats();
        let payload = serde_json::json!({
            "id": th.id.to_string(),
            "title": th.title,
            "harness": th.config.harness.label(),
            "provider": th.config.provider.label(),
            "model": th.config.model,
            "running": self.sidebar.running,
            "thread_count": self.sidebar.threads.len(),
            "active_thread": self.sidebar.active_thread,
            "steps": th.meter.steps,
            "input_tokens": th.meter.input_tokens,
            "output_tokens": th.meter.output_tokens,
            "elapsed_ms": th.meter.elapsed_ms,
            "transcript_path": th.transcript_path,
            "tool_trace": self.sidebar.active_run_tools,
            "swarm_nodes": last_swarm_nodes,
            "last_prompt": last_prompt,
            "last_response": last_assistant.as_ref().and_then(|v| v.get("text")).cloned(),
            "last_assistant": last_assistant,
            "last_error": last_error,
            "feedback_stats": {
                "total_records": fs.up_count + fs.down_count,
                "up_count": fs.up_count,
                "down_count": fs.down_count,
                "dpo_pair_count": fs.dpo_pair_count,
            }
        });
        self.engine.sync_agent_status(payload);
    }

    fn sync_native_tabs_to_engine(&self) {
        if !self.native_mode {
            return;
        }
        let eng = self.engine.clone();
        let tabs = self.tabs.clone();
        let active = self.active_tab;
        self.runtime.spawn(async move {
            eng.sync_native_tabs(tabs, active).await;
        });
    }

    fn is_chrome_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.omnibox.read(cx).focus_handle(cx).is_focused(window)
            || (self.find_bar.open
                && self.find_input.read(cx).focus_handle(cx).is_focused(window))
            || (self.passwords_open
                && (self
                    .password_user_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
                    || self
                        .password_secret_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)))
            || self.agent_input.read(cx).focus_handle(cx).is_focused(window)
            || (self.profiles_open
                && (self
                    .profile_create_name_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
                    || self
                        .profile_create_subtitle_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                    || self
                        .profile_edit_name_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                    || self
                        .profile_edit_subtitle_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)))
    }

    fn apply_native_command(
        &mut self,
        cmd: NativeCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match cmd {
            NativeCommand::NavigateActive(url) => {
                self.navigate_to(url, cx);
                self.drain_pending_native_navs(window, cx);
            }
            NativeCommand::OpenTab {
                tab_id,
                url,
                activate,
            } => {
                let dest = normalize_omnibox_input(&url);
                if activate {
                    for t in &mut self.tabs {
                        if t.lifecycle == TabLifecycle::Active {
                            t.lifecycle = TabLifecycle::Background;
                        }
                    }
                }
                self.tabs.push(TabInfo {
                    id: tab_id,
                    title: if dest == "solar://newtab" {
                        "Start Page".into()
                    } else {
                        dest.clone()
                    },
                    url: dest.clone(),
                    is_loading: dest != "solar://newtab",
                    lifecycle: if activate {
                        TabLifecycle::Active
                    } else {
                        TabLifecycle::Hibernated
                    },
                    target_id: None,
                    session_id: None,
                    last_active_at: Utc::now(),
                    pinned: false,
                    muted: false,
                    color: None,
                    group_id: None,
                });
                if activate {
                    self.active_tab = Some(tab_id);
                    let display = if dest == "solar://newtab" {
                        String::new()
                    } else {
                        dest.clone()
                    };
                    if !self.omnibox.read(cx).focus_handle(cx).is_focused(window) {
                        self.omnibox
                            .update(cx, |input, cx| input.set_text(display, cx));
                    }
                    self.maybe_poll_login_form();
                }
                if dest != "solar://newtab" {
                    self.pending_native_navs.push((tab_id, dest));
                    self.pending_native_work.store(true, Ordering::Release);
                }
                self.sync_native_tabs_to_engine();
                self.drain_pending_native_navs(window, cx);
            }
            NativeCommand::CloseTab(tab_id) => {
                self.close_tab(tab_id, cx);
            }
            NativeCommand::SwitchTab(tab_id) => {
                self.switch_tab(tab_id, cx);
                self.drain_pending_native_navs(window, cx);
            }
            NativeCommand::GoBack => self.go_back(),
            NativeCommand::GoForward => self.go_forward(),
            NativeCommand::Reload => self.reload(),
            NativeCommand::FindInPage { query, backwards } => {
                self.find_bar.open();
                self.find_bar.set_query(query.clone());
                self.find_input
                    .update(cx, |input, cx| input.set_text(query, cx));
                self.run_find_in_page(backwards, cx);
            }
            NativeCommand::CloseFindBar => {
                self.close_find_bar(cx);
            }
            NativeCommand::RunAgent { prompt, harness } => {
                if let Some(h) = harness.as_deref() {
                    let lower = h.to_ascii_lowercase();
                    let parts: Vec<&str> = lower.split(':').collect();
                    let default_leaf = SwarmConfig::sanitize_non_swarm(
                        self.sidebar.active().config.harness.clone(),
                    );
                    let parse_leaf = |seg: Option<&&str>| -> HarnessKind {
                        match seg.copied().unwrap_or("") {
                            "freehand" => HarnessKind::Freehand,
                            "browser" | "browser_agent" => HarnessKind::BrowserAgent,
                            "agy" | "antigravity" => {
                                HarnessKind::ExternalCli(ExternalCliKind::Antigravity)
                            }
                            "codex" => HarnessKind::ExternalCli(ExternalCliKind::Codex),
                            "gemini" | "gemini_cli" => {
                                HarnessKind::ExternalCli(ExternalCliKind::GeminiCli)
                            }
                            _ => default_leaf.clone(),
                        }
                    };
                    let target = match parts.first().copied().unwrap_or("") {
                        "freehand" => Some(HarnessKind::Freehand),
                        "browser" | "browser_agent" => Some(HarnessKind::BrowserAgent),
                        "antigravity" | "agy" => {
                            Some(HarnessKind::ExternalCli(ExternalCliKind::Antigravity))
                        }
                        "codex" => Some(HarnessKind::ExternalCli(ExternalCliKind::Codex)),
                        "gemini" | "gemini_cli" => {
                            Some(HarnessKind::ExternalCli(ExternalCliKind::GeminiCli))
                        }
                        "swarm" => {
                            let leaf = parse_leaf(parts.get(2));
                            match parts.get(1).copied().unwrap_or("") {
                                "product_comparison" => Some(HarnessKind::Swarm(
                                    SwarmConfig::for_profile(
                                        SwarmProfileKind::ProductComparison,
                                        leaf,
                                    ),
                                )),
                                "research" => Some(HarnessKind::Swarm(SwarmConfig::for_profile(
                                    SwarmProfileKind::Research,
                                    leaf,
                                ))),
                                "solution_landscape" => Some(HarnessKind::Swarm(
                                    SwarmConfig::for_profile(
                                        SwarmProfileKind::SolutionLandscape,
                                        leaf,
                                    ),
                                )),
                                "browser_ops" => Some(HarnessKind::Swarm(
                                    SwarmConfig::for_profile(SwarmProfileKind::BrowserOps, leaf),
                                )),
                                _ => None,
                            }
                        }
                        _ => None,
                    };
                    if let Some(new_harness) = target {
                        self.stop_agent_run(cx);
                        self.sidebar.spawn_thread(new_harness);
                    }
                } else if self.sidebar.running {
                    self.stop_agent_run(cx);
                }
                self.start_agent_run(prompt, cx);
            }
            NativeCommand::RunWorkflow(key) => {
                let norm = key.trim().to_ascii_lowercase();
                let canonical = match norm.as_str() {
                    "summarize" => "summarize-page",
                    "freehand" => "freehand-extract",
                    "dom" | "dom_links" => "ax-audit",
                    "compare" | "compare_tabs" => "multi-tab",
                    other => other,
                };
                if let Some(wf) = builtin_workflows().into_iter().find(|w| {
                    w.id.eq_ignore_ascii_case(canonical)
                        || w.title.eq_ignore_ascii_case(key.trim())
                }) {
                    if self.sidebar.running {
                        self.stop_agent_run(cx);
                    }
                    if matches!(
                        self.sidebar.active().config.harness,
                        HarnessKind::ExternalCli(_) | HarnessKind::Swarm(_)
                    ) {
                        self.sidebar.spawn_thread(wf.recommended_harness.clone());
                    }
                    self.launch_workflow(&wf, cx);
                }
            }
            NativeCommand::RateLastAgent {
                up,
                reason,
                export_dpo,
            } => {
                let last_idx = self
                    .sidebar
                    .active()
                    .items
                    .iter()
                    .rposition(|i| matches!(i, ThreadItem::Assistant { .. }));
                if let Some(idx) = last_idx {
                    self.rate_assistant_item(
                        idx,
                        if up {
                            FeedbackRating::Up
                        } else {
                            FeedbackRating::Down
                        },
                        reason,
                        cx,
                    );
                }
                if export_dpo {
                    self.export_dpo_dataset(cx);
                }
            }
        }
    }

    fn drain_pending_native_navs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_native_work.store(false, Ordering::Release);
        let queued = std::mem::take(&mut self.pending_native_navs);
        let (vp_w, vp_h) = self
            .viewport_bounds
            .lock()
            .ok()
            .and_then(|g| *g)
            .map(|b| {
                let w: f32 = b.size.width.into();
                let h: f32 = b.size.height.into();
                (w.round().max(360.0) as u32, h.round().max(240.0) as u32)
            })
            .unwrap_or((1020, 820));

        for (tab_id, url) in queued {
            if !self.tabs.iter().any(|t| t.id == tab_id) || url == "solar://newtab" {
                continue;
            }
            if self.native_tabs.contains_key(&tab_id) {
                cef_runtime::tab_navigate(tab_id, &url);
                if self.active_tab == Some(tab_id) {
                    self.pending_focus_active_native = true;
                }
                continue;
            }
            #[cfg(target_os = "macos")]
            {
                let theme = self.theme();
                // Single clip host view clips CEF's CALayer to `radius_xl()` (16px) minus `.p(px(1.0))`.
                // GPUI's post-NativeView SDF corner mask restores exact chrome_glass + 1px border curves.
                let is_dark = self.theme_mode == ThemeMode::Dark;
                let host_ns_view = cef_runtime::create_tab_host_view(15.0, vp_w, vp_h);
                let ptr = cef_runtime::ns_view_as_non_null(&host_ns_view);
                let Ok(native_view) = (unsafe { NativeView::new(ptr, window, cx) }) else {
                    continue;
                };
                native_view.set_background(theme.viewport_bg, cx);
                reserve_solar_actions(&native_view);
                if cef_runtime::create_native_browser(
                    tab_id,
                    &url,
                    &self.active_profile_id,
                    &host_ns_view,
                    vp_w,
                    vp_h,
                    is_dark,
                    self.cef_event_tx.clone(),
                    self.engine.clone(),
                ) {
                    self.native_tabs.insert(
                        tab_id,
                        NativeTabView {
                            host_ns_view,
                            native_view,
                        },
                    );
                    if self.active_tab == Some(tab_id) {
                        self.pending_focus_active_native = true;
                    }
                }
            }

            #[cfg(any(target_os = "windows", target_os = "linux"))]
            {
                use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                #[cfg(target_os = "windows")]
                let parent_window: cef::sys::cef_window_handle_t =
                    HasWindowHandle::window_handle(window)
                        .ok()
                        .and_then(|wh| match wh.as_raw() {
                            RawWindowHandle::Win32(h) => {
                                Some(cef::sys::HWND(h.hwnd.get() as *mut cef::sys::HWND__))
                            }
                            _ => None,
                        })
                        .unwrap_or(cef::sys::HWND(std::ptr::null_mut()));
                #[cfg(target_os = "linux")]
                let parent_window: cef::sys::cef_window_handle_t =
                    HasWindowHandle::window_handle(window)
                        .ok()
                        .and_then(|wh| match wh.as_raw() {
                            RawWindowHandle::Xlib(h) => {
                                Some(h.window as ::std::os::raw::c_ulong)
                            }
                            RawWindowHandle::Xcb(h) => {
                                Some(h.window.get() as ::std::os::raw::c_ulong)
                            }
                            _ => None,
                        })
                        .unwrap_or(0);
                let scale = window.scale_factor().clamp(1.0, 3.0);
                let scale_key = (scale * 100.0).round() as u32;
                if cef_runtime::create_osr_browser(
                    tab_id,
                    &url,
                    &self.active_profile_id,
                    parent_window,
                    vp_w,
                    vp_h,
                    scale,
                    self.active_tab == Some(tab_id),
                    self.cef_event_tx.clone(),
                    self.engine.clone(),
                ) {
                    self.native_tabs.insert(
                        tab_id,
                        NativeTabView {
                            last_size: (vp_w, vp_h, scale_key),
                        },
                    );
                    if self.active_tab == Some(tab_id) {
                        self.pending_focus_active_native = true;
                    }
                }
            }

            #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
            {
                let _ = (vp_w, vp_h);
            }
        }

        if self.pending_focus_active_native {
            self.pending_focus_active_native = false;
            if !self.is_chrome_input_focused(window, cx)
                && let Some(aid) = self.active_tab
                && let Some(_ntv) = self.native_tabs.get(&aid)
            {
                #[cfg(target_os = "macos")]
                {
                    let handle = _ntv.native_view.focus_handle(cx);
                    window.focus(&handle, cx);
                }
                #[cfg(not(target_os = "macos"))]
                {
                    window.focus(&self.viewport_focus, cx);
                }
                cef_runtime::tab_set_focus(aid, true);
            }
        }
    }

    fn apply_cef_event(
        &mut self,
        ev: CefUiEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            CefUiEvent::TitleChanged(tab_id, title) => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.title = title;
                }
                self.sync_native_tabs_to_engine();
            }
            CefUiEvent::UrlChanged(tab_id, url) => {
                let mut visit_title = String::new();
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.url = url.clone();
                    visit_title = tab.title.clone();
                }
                if !self.is_secondary_window {
                    self.history.record_visit(&url, &visit_title);
                }
                if self.active_tab == Some(tab_id) {
                    self.inline_autofill = None;
                    if url == "solar://newtab" {
                        self.active_login_draft = None;
                        self.active_saved_accounts.clear();
                    } else if (url.starts_with("http://") || url.starts_with("https://"))
                        && self
                            .active_login_draft
                            .as_ref()
                            .is_some_and(|(src_url, _)| src_url != &url)
                    {
                        let (_, draft) = self.active_login_draft.take().unwrap();
                        self.autofill_banner = None;
                        self.save_login_banner = Some(draft);
                    }
                    let display = if url == "solar://newtab" {
                        String::new()
                    } else {
                        url
                    };
                    if !self.omnibox.read(cx).focus_handle(cx).is_focused(window) {
                        self.omnibox
                            .update(cx, |input, cx| input.set_text(display, cx));
                    }
                    self.maybe_poll_login_form();
                }
                self.sync_native_tabs_to_engine();
                self.persist_session();
            }
            CefUiEvent::LoadingChanged {
                tab_id,
                is_loading,
                can_go_back,
                can_go_forward,
            } => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.is_loading = is_loading;
                }
                self.tab_nav_caps
                    .insert(tab_id, (can_go_back, can_go_forward));
                self.sync_native_tabs_to_engine();
                if !is_loading && self.active_tab == Some(tab_id) {
                    self.maybe_poll_login_form();
                }
            }
            CefUiEvent::FindResult {
                tab_id,
                count,
                active_ordinal,
            } => {
                if self.active_tab == Some(tab_id) {
                    self.find_bar
                        .update_result(count, count > 0 || active_ordinal > 0);
                }
            }
            CefUiEvent::OpenPopupTab(url) => {
                self.open_new_tab(&url, cx);
                self.drain_pending_native_navs(window, cx);
            }
            CefUiEvent::FullscreenChanged(tab_id, fullscreen) => {
                if self.active_tab == Some(tab_id) {
                    self.page_fullscreen = fullscreen;
                    if fullscreen != window.is_fullscreen() {
                        window.toggle_fullscreen();
                    }
                }
            }
            CefUiEvent::PermissionRequested {
                id,
                origin,
                label,
                is_media,
            } => {
                let host = extract_host(&origin).unwrap_or_else(|| origin.clone());
                let key = (origin.clone(), label.clone());
                if let Some(&allowed) = self.permission_decisions.get(&key) {
                    cef_runtime::respond_permission_prompt(id, is_media, allowed);
                } else {
                    self.pending_permission = Some(PendingPermissionPrompt {
                        id,
                        origin,
                        host,
                        label,
                        is_media,
                    });
                }
            }
            CefUiEvent::PermissionDismissed(id) => {
                if self
                    .pending_permission
                    .as_ref()
                    .is_some_and(|p| p.id == id)
                {
                    self.pending_permission = None;
                }
            }
            CefUiEvent::CertificateError { tab_id, url } => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.is_loading = false;
                }
                let host = extract_host(&url).unwrap_or(url);
                self.login_banner_notice = Some((
                    format!("Blocked insecure TLS certificate for {host}."),
                    true,
                    Instant::now(),
                ));
            }
            CefUiEvent::RendererCrashed { tab_id } => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.is_loading = false;
                }
                self.login_banner_notice = Some((
                    "Tab renderer stopped unexpectedly. Press ⌘R to reload.".into(),
                    true,
                    Instant::now(),
                ));
            }
            CefUiEvent::BrowserCreated(_) => {}
            CefUiEvent::BrowserClosed(tab_id) => {
                let was_mounted = self.native_tabs.remove(&tab_id).is_some();
                if was_mounted
                    && self.tabs.iter().any(|t| {
                        t.id == tab_id
                            && t.url != "solar://newtab"
                            && t.lifecycle != TabLifecycle::Hibernated
                    })
                {
                    self.close_tab(tab_id, cx);
                    self.drain_pending_native_navs(window, cx);
                }
            }
        }
    }

    fn navigate_to(&mut self, raw: String, cx: &mut Context<Self>) {
        let display = raw.clone();
        if self.native_mode {
            let url = normalize_omnibox_input(&raw);
            let Some(active_id) = self.active_tab else {
                return;
            };
            let omnibox_text = if url == "solar://newtab" {
                String::new()
            } else {
                url.clone()
            };
            self.omnibox
                .update(cx, |input, cx| input.set_text(omnibox_text, cx));
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == active_id) {
                tab.url = url.clone();
                if url == "solar://newtab" {
                    tab.title = "Start Page".into();
                    tab.is_loading = false;
                } else {
                    tab.title = url::Url::parse(&url)
                        .ok()
                        .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_owned()))
                        .filter(|h| !h.is_empty())
                        .unwrap_or_else(|| url.clone());
                    tab.is_loading = true;
                }
            }
            if url == "solar://newtab" {
                if self.native_tabs.remove(&active_id).is_some() {
                    cef_runtime::tab_close(active_id);
                }
                if let Some(prev) = self.tab_frames.remove(&active_id) {
                    cx.drop_image(prev, None);
                }
                self.current_frame = None;
            } else if self.native_tabs.contains_key(&active_id) {
                cef_runtime::tab_navigate(active_id, &url);
            } else {
                self.pending_native_navs.push((active_id, url));
                self.pending_native_work.store(true, Ordering::Release);
            }
            self.sync_native_tabs_to_engine();
            cx.notify();
            return;
        }
        let engine = self.engine.clone();
        self.omnibox.update(cx, |input, cx| {
            input.set_text(
                if display == "solar://newtab" {
                    ""
                } else {
                    &display
                },
                cx,
            );
        });
        self.runtime.spawn(async move {
            let _ = engine.navigate_active(&raw).await;
        });
        cx.notify();
    }

    fn open_new_tab(&mut self, url: &str, cx: &mut Context<Self>) {
        if self.native_mode {
            let dest = normalize_omnibox_input(url);
            let tab_id = TabId::new();
            for t in &mut self.tabs {
                if t.lifecycle == TabLifecycle::Active {
                    t.lifecycle = TabLifecycle::Background;
                }
            }
            self.tabs.push(TabInfo {
                id: tab_id,
                title: if dest == "solar://newtab" {
                    "Start Page".into()
                } else {
                    dest.clone()
                },
                url: dest.clone(),
                is_loading: dest != "solar://newtab",
                lifecycle: TabLifecycle::Active,
                target_id: None,
                session_id: None,
                last_active_at: Utc::now(),
                pinned: false,
                muted: false,
                color: None,
                group_id: None,
            });
            let prev_active = self.active_tab;
            self.active_tab = Some(tab_id);
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            {
                self.current_frame = None;
                cef_runtime::tab_activate_osr(None, prev_active, None);
            }
            #[cfg(not(any(target_os = "windows", target_os = "linux")))]
            let _ = prev_active;
            let omnibox_text = if dest == "solar://newtab" {
                String::new()
            } else {
                dest.clone()
            };
            self.omnibox
                .update(cx, |input, cx| input.set_text(omnibox_text, cx));
            if dest != "solar://newtab" {
                self.pending_native_navs.push((tab_id, dest));
                self.pending_native_work.store(true, Ordering::Release);
            }
            self.sync_native_tabs_to_engine();
            self.persist_session();
            cx.notify();
            return;
        }
        let engine = self.engine.clone();
        let dest = url.to_owned();
        self.runtime.spawn(async move {
            let _ = engine.open_tab(&dest, true).await;
        });
        cx.notify();
    }

    fn close_tab(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        self.inline_autofill = None;
        if self.native_mode {
            if self.native_tabs.remove(&tab_id).is_some() {
                cef_runtime::tab_close(tab_id);
            }
            if let Some(prev) = self.tab_frames.remove(&tab_id) {
                cx.drop_image(prev, None);
            }
            if self.active_tab == Some(tab_id) {
                self.current_frame = None;
            }
            self.tab_nav_caps.remove(&tab_id);
            if let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) {
                let closed_url = self.tabs[idx].url.clone();
                self.history.push_closed_tab(&closed_url);
                self.tabs.remove(idx);
                if self.tabs.is_empty() {
                    let fallback = TabInfo {
                        id: TabId::new(),
                        title: "Start Page".into(),
                        url: "solar://newtab".into(),
                        is_loading: false,
                        lifecycle: TabLifecycle::Active,
                        target_id: None,
                        session_id: None,
                        last_active_at: Utc::now(),
                        pinned: false,
                        muted: false,
                        color: None,
                        group_id: None,
                    };
                    self.active_tab = Some(fallback.id);
                    self.tabs.push(fallback);
                } else if self.active_tab == Some(tab_id) {
                    let next_idx = idx.min(self.tabs.len() - 1);
                    let next_id = self.tabs[next_idx].id;
                    self.switch_tab(next_id, cx);
                    return;
                }
            }
            let display = self
                .current_active_tab()
                .map(|t| {
                    if t.url == "solar://newtab" {
                        String::new()
                    } else {
                        t.url.clone()
                    }
                })
                .unwrap_or_default();
            self.omnibox
                .update(cx, |input, cx| input.set_text(display, cx));
            self.sync_native_tabs_to_engine();
            self.persist_session();
            cx.notify();
            return;
        }
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let _ = engine.close_tab(tab_id).await;
        });
        cx.notify();
    }

    fn switch_tab(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        self.inline_autofill = None;
        self.tab_context_menu = None;
        if self.native_mode {
            let mut target_url = None;
            let mut target_group = None;
            for t in &mut self.tabs {
                if t.id == tab_id {
                    t.lifecycle = TabLifecycle::Active;
                    t.last_active_at = Utc::now();
                    target_url = Some(t.url.clone());
                    target_group = t.group_id;
                } else if t.lifecycle == TabLifecycle::Active {
                    t.lifecycle = TabLifecycle::Background;
                }
            }
            if let Some(gid) = target_group
                && let Some(g) = self.tab_groups.iter_mut().find(|g| g.id == gid)
            {
                g.collapsed = false;
            }
            let prev_active = self.active_tab;
            self.active_tab = Some(tab_id);
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            {
                let vp_metrics = self.current_osr_viewport_metrics();
                if let Some((w, h, scale)) = vp_metrics
                    && let Some(ntv) = self.native_tabs.get_mut(&tab_id)
                {
                    ntv.last_size = (w, h, (scale * 100.0).round() as u32);
                }
                let active_osr = if target_url.as_deref() != Some("solar://newtab")
                    && self.native_tabs.contains_key(&tab_id)
                {
                    Some(tab_id)
                } else {
                    None
                };
                self.current_frame = if active_osr.is_some() {
                    self.tab_frames.get(&tab_id).cloned()
                } else {
                    None
                };
                cef_runtime::tab_activate_osr(active_osr, prev_active, vp_metrics);
            }
            #[cfg(not(any(target_os = "windows", target_os = "linux")))]
            let _ = prev_active;
            if let Some(url) = target_url {
                let display = if url == "solar://newtab" {
                    String::new()
                } else {
                    url.clone()
                };
                self.omnibox
                    .update(cx, |input, cx| input.set_text(display, cx));
                if url != "solar://newtab" && !self.native_tabs.contains_key(&tab_id) {
                    self.pending_native_navs.push((tab_id, url));
                    self.pending_native_work.store(true, Ordering::Release);
                } else if url != "solar://newtab" {
                    self.pending_focus_active_native = true;
                    self.pending_native_work.store(true, Ordering::Release);
                }
            }
            self.sync_native_tabs_to_engine();
            self.persist_session();
            cx.notify();
            return;
        }
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let _ = engine.switch_tab(tab_id).await;
        });
        cx.notify();
    }

    fn hibernate_tabs(&mut self, cx: &mut Context<Self>) {
        if self.native_mode {
            let active = self.active_tab;
            for tab in &mut self.tabs {
                if Some(tab.id) != active && !tab.pinned {
                    if self.native_tabs.remove(&tab.id).is_some() {
                        cef_runtime::tab_close(tab.id);
                        tab.lifecycle = TabLifecycle::Hibernated;
                    }
                    if let Some(prev) = self.tab_frames.remove(&tab.id) {
                        cx.drop_image(prev, None);
                    }
                }
            }
            self.sync_native_tabs_to_engine();
            cx.notify();
            return;
        }
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let _ = engine.hibernate_background_tabs().await;
        });
        cx.notify();
    }

    fn go_back(&mut self) {
        if self.native_mode {
            if let Some(aid) = self.active_tab
                && self.native_tabs.contains_key(&aid)
            {
                cef_runtime::tab_go_back(aid);
            }
            return;
        }
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let _ = engine.go_back().await;
        });
    }

    fn go_forward(&mut self) {
        if self.native_mode {
            if let Some(aid) = self.active_tab
                && self.native_tabs.contains_key(&aid)
            {
                cef_runtime::tab_go_forward(aid);
            }
            return;
        }
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let _ = engine.go_forward().await;
        });
    }

    fn reload(&mut self) {
        if self.native_mode {
            if let Some(aid) = self.active_tab
                && self.native_tabs.contains_key(&aid)
            {
                cef_runtime::tab_reload(aid);
            }
            return;
        }
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let _ = engine.reload().await;
        });
    }

    fn apply_theme_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        self.theme_mode = mode;
        let theme = self.theme();
        for input in [
            &self.omnibox,
            &self.agent_input,
            &self.find_input,
            &self.custom_name_input,
            &self.custom_bin_input,
            &self.custom_args_input,
            &self.provider_token_input,
            &self.endpoint_name_input,
            &self.endpoint_url_input,
            &self.endpoint_model_input,
            &self.endpoint_key_input,
            &self.password_user_input,
            &self.password_secret_input,
            &self.group_name_input,
            &self.profile_create_name_input,
            &self.profile_create_subtitle_input,
            &self.profile_edit_name_input,
            &self.profile_edit_subtitle_input,
        ] {
            input.update(cx, |i, cx| {
                i.set_colors(
                    theme.text_primary,
                    theme.text_muted,
                    theme.accent,
                    theme.selection_bg,
                    cx,
                );
            });
        }
        let dark = mode == ThemeMode::Dark;
        if self.native_mode {
            cef_runtime::set_app_appearance(dark);
            #[cfg(target_os = "macos")]
            for ntv in self.native_tabs.values() {
                ntv.native_view.set_background(theme.viewport_bg, cx);
            }
        } else {
            let eng = self.engine.clone();
            self.runtime.spawn(async move {
                eng.set_color_scheme(dark).await;
            });
        }
        cx.notify();
    }

    fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        self.theme_pinned = true;
        let next = match self.theme_mode {
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
        };
        self.profile_settings.theme_pref = match next {
            ThemeMode::Dark => ProfileThemePref::Dark,
            ThemeMode::Light => ProfileThemePref::Light,
        };
        self.profile_settings
            .save_for_profile(&self.active_profile_id);
        self.apply_theme_mode(next, cx);
    }

    fn restart_host(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let _ = engine.restart_host().await;
        });
        cx.notify();
    }

    fn run_find_in_page(&mut self, backwards: bool, cx: &mut Context<Self>) {
        let query = self.find_bar.query.clone();
        if self.native_mode {
            if let Some(aid) = self.active_tab
                && self.native_tabs.contains_key(&aid)
            {
                let find_next = !query.is_empty() && query == self.last_find_query;
                self.last_find_query = query.clone();
                cef_runtime::tab_find(aid, &query, !backwards, find_next);
            }
            cx.notify();
            return;
        }
        let engine = self.engine.clone();
        let rt = Arc::clone(&self.runtime);
        cx.spawn(async move |this, cx| {
            let res = rt
                .spawn(async move { engine.find_in_page(&query, backwards).await })
                .await
                .ok()
                .and_then(Result::ok);
            if let Some((count, found)) = res {
                let _ = this.update(cx, |this, cx| {
                    this.find_bar.update_result(count, found);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn close_find_bar(&mut self, cx: &mut Context<Self>) {
        self.find_bar.close();
        self.last_find_query.clear();
        if self.native_mode {
            if let Some(aid) = self.active_tab
                && self.native_tabs.contains_key(&aid)
            {
                cef_runtime::tab_stop_finding(aid);
                self.pending_focus_active_native = true;
                self.pending_native_work.store(true, Ordering::Release);
            }
            cx.notify();
            return;
        }
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            engine.clear_find_in_page().await;
        });
        cx.notify();
    }

    fn switch_tab_by_index(&mut self, idx: usize, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(idx) {
            self.switch_tab(tab.id, cx);
        }
    }

    fn cycle_tab(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.tabs.len() <= 1 {
            return;
        }
        let cur = self
            .active_tab
            .and_then(|aid| self.tabs.iter().position(|t| t.id == aid))
            .unwrap_or(0);
        let len = self.tabs.len() as isize;
        let next = ((cur as isize + delta).rem_euclid(len)) as usize;
        self.switch_tab_by_index(next, cx);
    }

    /// Detach the active tab into its own window with an isolated `BrowserEngine` handle.
    fn detach_active_tab(&mut self, cx: &mut Context<Self>) {
        if let Some(tab_id) = self.active_tab {
            self.detach_tab(tab_id, cx);
        }
    }

    fn detach_tab(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id).cloned() else {
            return;
        };
        let url = tab.url.clone();
        self.spawn_detached_window(vec![(url, tab.title.clone())], cx);
        if self.tabs.len() > 1 {
            self.close_tab(tab_id, cx);
        }
    }

    fn detach_group(&mut self, group_id: TabGroupId, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        let members: Vec<(TabId, String, String)> = self
            .tabs
            .iter()
            .filter(|t| t.group_id == Some(group_id))
            .map(|t| (t.id, t.url.clone(), t.title.clone()))
            .collect();
        if members.is_empty() {
            return;
        }
        let urls: Vec<(String, String)> = members
            .iter()
            .map(|(_, url, title)| (url.clone(), title.clone()))
            .collect();
        self.spawn_detached_window(urls, cx);
        let ids: Vec<TabId> = members.into_iter().map(|(id, _, _)| id).collect();
        self.close_tabs_batch(ids, None, cx);
    }

    fn spawn_detached_window(&mut self, pages: Vec<(String, String)>, cx: &mut Context<Self>) {
        if pages.is_empty() {
            return;
        }
        let rt = Arc::clone(&self.runtime);
        let detached_engine = if self.native_mode {
            let status = self.engine_status.clone();
            let debug_port = status.debug_port.unwrap_or(0);
            let version = status.browser_version;
            let profile = std::path::PathBuf::from(status.profile_dir);
            rt.block_on(BrowserEngine::new_detached_native(
                debug_port, version, profile,
            ))
        } else {
            self.engine.clone()
        };
        let bounds = Bounds::centered(None, size(px(1280.0), px(840.0)), cx);

        let current_mode = self.theme_mode;
        let profile_id = self.active_profile_id.clone();
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_background: WindowBackgroundAppearance::Blurred,
                titlebar: Some(TitlebarOptions {
                    title: Some("Solar".into()),
                    appears_transparent: cfg!(target_os = "macos"),
                    traffic_light_position: if cfg!(target_os = "macos") {
                        Some(point(px(16.0), px(15.0)))
                    } else {
                        None
                    },
                }),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    let mut browser = SolarBrowser::new_detached(
                        rt,
                        detached_engine,
                        profile_id,
                        Some(current_mode),
                        window,
                        cx,
                    );
                    for (idx, (url, _)) in pages.into_iter().enumerate() {
                        if idx == 0 {
                            if url != "solar://newtab" {
                                browser.open_initial_url(url, window, cx);
                            }
                        } else {
                            browser.open_new_tab(&url, cx);
                        }
                    }
                    browser.focus_handle(cx).focus(window, cx);
                    browser
                })
            },
        )
        .detach_and_log_err(cx);
    }

    fn normalize_tabs(&mut self) {
        normalize_tab_strip_order(&mut self.tabs, &mut self.tab_groups);
    }

    fn open_tab_context_menu(
        &mut self,
        tab_id: TabId,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.tab_context_menu = Some(TabContextMenuState {
            target: TabMenuTarget::Tab(tab_id),
            anchor,
        });
        cx.notify();
    }

    fn open_group_context_menu(
        &mut self,
        group_id: TabGroupId,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current_name = self
            .tab_groups
            .iter()
            .find(|g| g.id == group_id)
            .map(|g| g.name.clone())
            .unwrap_or_default();
        self.group_name_input
            .update(cx, |input, cx| input.set_text(current_name, cx));
        self.group_name_input.read(cx).focus_handle(cx).focus(window, cx);
        self.tab_context_menu = Some(TabContextMenuState {
            target: TabMenuTarget::Group(group_id),
            anchor,
        });
        cx.notify();
    }

    fn open_new_tab_next_to(
        &mut self,
        anchor_tab_id: TabId,
        inherit_group: bool,
        cx: &mut Context<Self>,
    ) {
        self.tab_context_menu = None;
        let Some(idx) = self.tabs.iter().position(|t| t.id == anchor_tab_id) else {
            self.open_new_tab("solar://newtab", cx);
            return;
        };
        let group_id = if inherit_group && !self.tabs[idx].pinned {
            self.tabs[idx].group_id
        } else {
            None
        };
        if let Some(gid) = group_id
            && let Some(g) = self.tab_groups.iter_mut().find(|g| g.id == gid)
        {
            g.collapsed = false;
        }
        let tab_id = TabId::new();
        for t in &mut self.tabs {
            if t.lifecycle == TabLifecycle::Active {
                t.lifecycle = TabLifecycle::Background;
            }
        }
        let insert_idx = (idx + 1).min(self.tabs.len());
        self.tabs.insert(
            insert_idx,
            TabInfo {
                id: tab_id,
                title: "Start Page".into(),
                url: "solar://newtab".into(),
                is_loading: false,
                lifecycle: TabLifecycle::Active,
                target_id: None,
                session_id: None,
                last_active_at: Utc::now(),
                pinned: false,
                muted: false,
                color: None,
                group_id,
            },
        );
        let prev_active = self.active_tab;
        self.active_tab = Some(tab_id);
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        {
            self.current_frame = None;
            cef_runtime::tab_activate_osr(None, prev_active, None);
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        let _ = prev_active;
        self.omnibox
            .update(cx, |input, cx| input.set_text(String::new(), cx));
        self.normalize_tabs();
        self.sync_native_tabs_to_engine();
        self.persist_session();
        cx.notify();
    }

    fn open_new_tab_in_group(&mut self, group_id: TabGroupId, cx: &mut Context<Self>) {
        if let Some(last_id) = self
            .tabs
            .iter()
            .rev()
            .find(|t| t.group_id == Some(group_id))
            .map(|t| t.id)
        {
            self.open_new_tab_next_to(last_id, true, cx);
        } else {
            self.open_new_tab("solar://newtab", cx);
        }
    }

    fn duplicate_tab(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        let src = self.tabs[idx].clone();
        let new_id = TabId::new();
        for t in &mut self.tabs {
            if t.lifecycle == TabLifecycle::Active {
                t.lifecycle = TabLifecycle::Background;
            }
        }
        let dest = src.url.clone();
        let new_tab = TabInfo {
            id: new_id,
            title: src.title.clone(),
            url: dest.clone(),
            is_loading: self.native_mode && dest != "solar://newtab",
            lifecycle: TabLifecycle::Active,
            target_id: None,
            session_id: None,
            last_active_at: Utc::now(),
            pinned: false,
            muted: false,
            color: src.color,
            group_id: if src.pinned { None } else { src.group_id },
        };
        if self.native_mode {
            self.tabs.insert((idx + 1).min(self.tabs.len()), new_tab);
            let prev_active = self.active_tab;
            self.active_tab = Some(new_id);
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            {
                self.current_frame = None;
                cef_runtime::tab_activate_osr(None, prev_active, None);
            }
            #[cfg(not(any(target_os = "windows", target_os = "linux")))]
            let _ = prev_active;
            let omnibox_text = if dest == "solar://newtab" {
                String::new()
            } else {
                dest.clone()
            };
            self.omnibox
                .update(cx, |input, cx| input.set_text(omnibox_text, cx));
            if dest != "solar://newtab" {
                self.pending_native_navs.push((new_id, dest));
                self.pending_native_work.store(true, Ordering::Release);
            }
            self.normalize_tabs();
            self.sync_native_tabs_to_engine();
            self.persist_session();
            cx.notify();
            return;
        }
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let _ = engine.open_tab(&dest, true).await;
        });
        cx.notify();
    }

    fn reload_tab(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        if self.native_mode {
            if self.native_tabs.contains_key(&tab_id) {
                cef_runtime::tab_reload(tab_id);
            } else if let Some(url) = self
                .tabs
                .iter()
                .find(|t| t.id == tab_id)
                .map(|t| t.url.clone())
                && url != "solar://newtab"
            {
                self.pending_native_navs.push((tab_id, url));
                self.pending_native_work.store(true, Ordering::Release);
            }
        } else {
            self.reload();
        }
        cx.notify();
    }

    fn toggle_pin_tab(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.pinned = !tab.pinned;
            if tab.pinned {
                tab.group_id = None;
            }
        }
        self.normalize_tabs();
        self.sync_native_tabs_to_engine();
        self.persist_session();
        cx.notify();
    }

    fn toggle_mute_tab(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.muted = !tab.muted;
            let muted = tab.muted;
            if self.native_mode && self.native_tabs.contains_key(&tab_id) {
                cef_runtime::tab_set_muted(tab_id, muted);
            }
        }
        self.sync_native_tabs_to_engine();
        self.persist_session();
        cx.notify();
    }

    fn hibernate_single_tab(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        if Some(tab_id) == self.active_tab {
            return;
        }
        if self.native_mode
            && let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id)
            && self.native_tabs.remove(&tab_id).is_some()
        {
            cef_runtime::tab_close(tab_id);
            if let Some(prev) = self.tab_frames.remove(&tab_id) {
                cx.drop_image(prev, None);
            }
            tab.lifecycle = TabLifecycle::Hibernated;
            self.sync_native_tabs_to_engine();
            cx.notify();
        }
    }

    fn set_tab_color(&mut self, tab_id: TabId, color: Option<TabColor>, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.color = color;
        }
        self.sync_native_tabs_to_engine();
        self.persist_session();
        cx.notify();
    }

    fn create_group_for_tab(
        &mut self,
        tab_id: TabId,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_ref) = self.tabs.iter().find(|t| t.id == tab_id) else {
            return;
        };
        let (name, color) = auto_name_and_color_for_tabs(&[tab_ref], self.tab_groups.len());
        let gid = TabGroupId::new();
        self.tab_groups.push(TabGroup {
            id: gid,
            name,
            color,
            collapsed: false,
        });
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.pinned = false;
            tab.group_id = Some(gid);
        }
        self.normalize_tabs();
        self.sync_native_tabs_to_engine();
        self.persist_session();
        self.open_group_context_menu(gid, anchor, window, cx);
    }

    fn add_tab_to_group(&mut self, tab_id: TabId, group_id: TabGroupId, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        if !self.tab_groups.iter().any(|g| g.id == group_id) {
            return;
        }
        if let Some(g) = self.tab_groups.iter_mut().find(|g| g.id == group_id) {
            g.collapsed = false;
        }
        if let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) {
            let mut tab = self.tabs.remove(idx);
            tab.pinned = false;
            tab.group_id = Some(group_id);
            let insert_at = self
                .tabs
                .iter()
                .rposition(|t| t.group_id == Some(group_id))
                .map(|p| p + 1)
                .unwrap_or_else(|| self.tabs.len());
            self.tabs.insert(insert_at.min(self.tabs.len()), tab);
        }
        self.normalize_tabs();
        self.sync_native_tabs_to_engine();
        self.persist_session();
        cx.notify();
    }

    fn remove_tab_from_group(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        if let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) {
            let Some(gid) = self.tabs[idx].group_id else {
                return;
            };
            let mut tab = self.tabs.remove(idx);
            tab.group_id = None;
            let insert_at = self
                .tabs
                .iter()
                .rposition(|t| t.group_id == Some(gid))
                .map(|p| p + 1)
                .unwrap_or_else(|| idx.min(self.tabs.len()));
            self.tabs.insert(insert_at.min(self.tabs.len()), tab);
        }
        self.normalize_tabs();
        self.sync_native_tabs_to_engine();
        self.persist_session();
        cx.notify();
    }

    fn toggle_group_collapsed(&mut self, group_id: TabGroupId, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        let mut now_collapsed = false;
        if let Some(g) = self.tab_groups.iter_mut().find(|g| g.id == group_id) {
            g.collapsed = !g.collapsed;
            now_collapsed = g.collapsed;
        }
        if now_collapsed
            && let Some(aid) = self.active_tab
            && self
                .tabs
                .iter()
                .any(|t| t.id == aid && t.group_id == Some(group_id))
        {
            let collapsed_set: HashSet<TabGroupId> = self
                .tab_groups
                .iter()
                .filter(|g| g.collapsed)
                .map(|g| g.id)
                .collect();
            if let Some(alt_id) = self
                .tabs
                .iter()
                .find(|t| {
                    t.group_id
                        .is_none_or(|gid| !collapsed_set.contains(&gid))
                })
                .map(|t| t.id)
            {
                self.switch_tab(alt_id, cx);
                return;
            }
        }
        self.persist_session();
        cx.notify();
    }

    fn set_group_color(&mut self, group_id: TabGroupId, color: TabColor, cx: &mut Context<Self>) {
        if let Some(g) = self.tab_groups.iter_mut().find(|g| g.id == group_id) {
            g.color = color;
        }
        self.persist_session();
        cx.notify();
    }

    fn ungroup(&mut self, group_id: TabGroupId, cx: &mut Context<Self>) {
        self.tab_context_menu = None;
        for tab in &mut self.tabs {
            if tab.group_id == Some(group_id) {
                tab.group_id = None;
            }
        }
        self.tab_groups.retain(|g| g.id != group_id);
        self.normalize_tabs();
        self.sync_native_tabs_to_engine();
        self.persist_session();
        cx.notify();
    }

    fn close_tabs_batch(
        &mut self,
        ids_to_close: Vec<TabId>,
        preferred_keep: Option<TabId>,
        cx: &mut Context<Self>,
    ) {
        self.tab_context_menu = None;
        if ids_to_close.is_empty() {
            return;
        }
        let close_set: HashSet<TabId> = ids_to_close.into_iter().collect();
        self.inline_autofill = None;
        if self.native_mode {
            let mut kept_tabs = Vec::with_capacity(self.tabs.len());
            for tab in self.tabs.drain(..) {
                if close_set.contains(&tab.id) {
                    if self.native_tabs.remove(&tab.id).is_some() {
                        cef_runtime::tab_close(tab.id);
                    }
                    if let Some(prev) = self.tab_frames.remove(&tab.id) {
                        cx.drop_image(prev, None);
                    }
                    if self.active_tab == Some(tab.id) {
                        self.current_frame = None;
                    }
                    self.tab_nav_caps.remove(&tab.id);
                    self.history.push_closed_tab(&tab.url);
                } else {
                    kept_tabs.push(tab);
                }
            }
            self.tabs = kept_tabs;
            if self.tabs.is_empty() {
                let fallback = TabInfo {
                    id: TabId::new(),
                    title: "Start Page".into(),
                    url: "solar://newtab".into(),
                    is_loading: false,
                    lifecycle: TabLifecycle::Active,
                    target_id: None,
                    session_id: None,
                    last_active_at: Utc::now(),
                    pinned: false,
                    muted: false,
                    color: None,
                    group_id: None,
                };
                self.active_tab = Some(fallback.id);
                self.tabs.push(fallback);
            } else if self
                .active_tab
                .is_none_or(|aid| close_set.contains(&aid) || !self.tabs.iter().any(|t| t.id == aid))
            {
                let next_id = preferred_keep
                    .filter(|id| self.tabs.iter().any(|t| t.id == *id))
                    .unwrap_or_else(|| self.tabs[self.tabs.len() - 1].id);
                self.normalize_tabs();
                self.switch_tab(next_id, cx);
                return;
            }
            self.normalize_tabs();
            let display = self
                .current_active_tab()
                .map(|t| {
                    if t.url == "solar://newtab" {
                        String::new()
                    } else {
                        t.url.clone()
                    }
                })
                .unwrap_or_default();
            self.omnibox
                .update(cx, |input, cx| input.set_text(display, cx));
            self.sync_native_tabs_to_engine();
            self.persist_session();
            cx.notify();
            return;
        }
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            for id in close_set {
                let _ = engine.close_tab(id).await;
            }
        });
        cx.notify();
    }

    fn close_other_tabs(&mut self, keep_id: TabId, cx: &mut Context<Self>) {
        let ids = tabs_to_close_others(&self.tabs, keep_id);
        self.close_tabs_batch(ids, Some(keep_id), cx);
    }

    fn close_tabs_to_right(&mut self, anchor_id: TabId, cx: &mut Context<Self>) {
        let ids = tabs_to_close_right(&self.tabs, anchor_id);
        self.close_tabs_batch(ids, Some(anchor_id), cx);
    }

    fn close_tabs_to_left(&mut self, anchor_id: TabId, cx: &mut Context<Self>) {
        let ids = tabs_to_close_left(&self.tabs, anchor_id);
        self.close_tabs_batch(ids, Some(anchor_id), cx);
    }

    fn close_group(&mut self, group_id: TabGroupId, cx: &mut Context<Self>) {
        let ids: Vec<TabId> = self
            .tabs
            .iter()
            .filter(|t| t.group_id == Some(group_id))
            .map(|t| t.id)
            .collect();
        self.close_tabs_batch(ids, None, cx);
    }

    fn handle_tab_drop(&mut self, dragged_id: TabId, target_id: TabId, cx: &mut Context<Self>) {
        let hint = self
            .tab_drop_hint
            .take()
            .unwrap_or(TabDropHint::GroupWith(target_id));
        if dragged_id == target_id {
            cx.notify();
            return;
        }
        match hint {
            TabDropHint::GroupWith(tid) if tid == target_id => {
                let (Some(d_idx), Some(t_idx)) = (
                    self.tabs.iter().position(|t| t.id == dragged_id),
                    self.tabs.iter().position(|t| t.id == target_id),
                ) else {
                    return;
                };
                let target_group = self.tabs[t_idx].group_id;
                let dragged_group = self.tabs[d_idx].group_id;
                let gid = if let Some(existing) = target_group {
                    existing
                } else if let Some(existing) = dragged_group {
                    self.tabs[t_idx].pinned = false;
                    self.tabs[t_idx].group_id = Some(existing);
                    existing
                } else {
                    let (name, color) = auto_name_and_color_for_tabs(
                        &[&self.tabs[t_idx], &self.tabs[d_idx]],
                        self.tab_groups.len(),
                    );
                    let new_gid = TabGroupId::new();
                    self.tab_groups.push(TabGroup {
                        id: new_gid,
                        name,
                        color,
                        collapsed: false,
                    });
                    self.tabs[t_idx].pinned = false;
                    self.tabs[t_idx].group_id = Some(new_gid);
                    new_gid
                };
                if let Some(g) = self.tab_groups.iter_mut().find(|g| g.id == gid) {
                    g.collapsed = false;
                }
                let mut dragged = self.tabs.remove(d_idx);
                dragged.pinned = false;
                dragged.group_id = Some(gid);
                let new_t_idx = self
                    .tabs
                    .iter()
                    .position(|t| t.id == target_id)
                    .unwrap_or(self.tabs.len().saturating_sub(1));
                self.tabs
                    .insert((new_t_idx + 1).min(self.tabs.len()), dragged);
            }
            TabDropHint::InsertBefore(tid) | TabDropHint::InsertAfter(tid) => {
                let insert_after = matches!(hint, TabDropHint::InsertAfter(_));
                let Some(d_idx) = self.tabs.iter().position(|t| t.id == dragged_id) else {
                    return;
                };
                let mut dragged = self.tabs.remove(d_idx);
                let Some(t_idx) = self.tabs.iter().position(|t| t.id == tid) else {
                    self.tabs.push(dragged);
                    return;
                };
                let target_pinned = self.tabs[t_idx].pinned;
                let target_group = self.tabs[t_idx].group_id;
                if target_pinned {
                    if !dragged.pinned {
                        let first_unpinned = self
                            .tabs
                            .iter()
                            .position(|t| !t.pinned)
                            .unwrap_or(self.tabs.len());
                        dragged.group_id = None;
                        self.tabs.insert(first_unpinned, dragged);
                        self.normalize_tabs();
                        self.sync_native_tabs_to_engine();
                        self.persist_session();
                        cx.notify();
                        return;
                    }
                } else {
                    dragged.pinned = false;
                    let neighbor_idx = if insert_after {
                        t_idx.checked_add(1)
                    } else {
                        t_idx.checked_sub(1)
                    };
                    let inside_same_group = target_group.is_some()
                        && (dragged.group_id == target_group
                            || neighbor_idx
                                .and_then(|ni| self.tabs.get(ni))
                                .is_some_and(|n| n.group_id == target_group));
                    if inside_same_group {
                        dragged.group_id = target_group;
                    } else if dragged.group_id != target_group {
                        dragged.group_id = None;
                    }
                }
                let pos = if insert_after { t_idx + 1 } else { t_idx };
                self.tabs.insert(pos.min(self.tabs.len()), dragged);
            }
            TabDropHint::JoinGroup(gid) => {
                self.add_tab_to_group(dragged_id, gid, cx);
                return;
            }
            _ => {}
        }
        self.normalize_tabs();
        self.sync_native_tabs_to_engine();
        self.persist_session();
        cx.notify();
    }

    fn handle_tab_drop_on_group(
        &mut self,
        dragged_id: TabId,
        group_id: TabGroupId,
        cx: &mut Context<Self>,
    ) {
        self.tab_drop_hint = None;
        self.add_tab_to_group(dragged_id, group_id, cx);
    }

    fn start_agent_run(&mut self, prompt: String, cx: &mut Context<Self>) {
        if self.sidebar.running {
            return;
        }
        self.sidebar.open = true;
        self.sidebar.launcher_open = false;
        self.sidebar.providers_open = false;
        self.sidebar.swarm_open = false;
        self.sidebar.settings_open = false;
        self.sidebar.running = true;
        self.sidebar.active_run_prompt = prompt.clone();
        self.sidebar.active_run_tools.clear();
        self.thinking_tick = 0;
        self.run_started_at = Some(Instant::now());
        self.sidebar.active_mut().items.push(ThreadItem::User {
            text: prompt.clone(),
            timestamp: Utc::now(),
        });
        self.chat_scroll.scroll_to_bottom();

        let (cancel_tx, cancel_rx) = watch::channel(false);
        self.agent_cancel_tx = Some(cancel_tx);

        let config = self.sidebar.active().config.clone();
        let engine = self.engine.clone();
        let tx = self.agent_events_tx.clone();
        let tx_guard = tx.clone();
        self.runtime.spawn(async move {
            let join = tokio::spawn(async move {
                let _ = run_agent(prompt, config, engine, tx, cancel_rx).await;
            });
            if let Err(join_err) = join.await {
                let _ = tx_guard.send(AgentEvent::Error(format!("Agent run aborted: {join_err}")));
            }
        });
        self.sync_agent_status_to_engine();
        cx.notify();
    }

    fn stop_agent_run(&mut self, cx: &mut Context<Self>) {
        if let Some(tx) = self.agent_cancel_tx.take() {
            let _ = tx.send(true);
        }
        self.sidebar.running = false;
        self.run_started_at = None;
        self.sync_agent_status_to_engine();
        cx.notify();
    }

    fn launch_workflow(&mut self, workflow: &WorkflowPreset, cx: &mut Context<Self>) {
        // Respect user-selected external/custom CLI or swarm harness;
        // only auto-select recommended built-in harness when running built-in harnesses.
        if !matches!(
            self.sidebar.active().config.harness,
            HarnessKind::ExternalCli(_) | HarnessKind::CustomCli(_) | HarnessKind::Swarm(_)
        ) {
            self.sidebar.active_mut().config.harness = workflow.recommended_harness.clone();
        }
        self.start_agent_run(workflow.prompt.to_owned(), cx);
    }

    fn toggle_agent_launcher(&mut self, cx: &mut Context<Self>) {
        self.sidebar.launcher_open = !self.sidebar.launcher_open;
        if self.sidebar.launcher_open {
            self.sidebar.settings_open = false;
            self.sidebar.providers_open = false;
            self.sidebar.swarm_open = false;
            self.sidebar.refresh_detected_clis();
        }
        cx.notify();
    }

    fn toggle_providers_drawer(&mut self, cx: &mut Context<Self>) {
        self.sidebar.providers_open = !self.sidebar.providers_open;
        if self.sidebar.providers_open {
            self.sidebar.launcher_open = false;
            self.sidebar.swarm_open = false;
            self.sidebar.settings_open = false;
            self.sidebar.model_dropdown_open = false;
            self.sidebar
                .refresh_auth_store_for_profile(&self.active_profile_id);
            self.discover_models_for_active_target(false, cx);
        }
        cx.notify();
    }

    fn toggle_swarm_drawer(&mut self, cx: &mut Context<Self>) {
        self.sidebar.swarm_open = !self.sidebar.swarm_open;
        if self.sidebar.swarm_open {
            self.sidebar.launcher_open = false;
            self.sidebar.providers_open = false;
            self.sidebar.settings_open = false;
            self.sidebar.refresh_detected_clis();
        }
        cx.notify();
    }

    fn rate_assistant_item(
        &mut self,
        item_idx: usize,
        rating: FeedbackRating,
        reason: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let active_url = self
            .current_active_tab()
            .map(|t| t.url.clone())
            .unwrap_or_default();
        let (session_id, harness_label, provider_label, model, speed_label, swarm_profile, meter) = {
            let th = self.sidebar.active();
            let swarm_prof = match &th.config.harness {
                HarnessKind::Swarm(cfg) => Some(cfg.name.clone()),
                _ => None,
            };
            (
                th.config.session_id,
                th.config.harness.label(),
                th.config.provider.label().to_owned(),
                th.config.model.clone(),
                th.config.speed_profile.label().to_owned(),
                swarm_prof,
                th.meter.clone(),
            )
        };
        let Some((prompt, response, tool_trace, elapsed_ms, resolved_reason)) = ({
            let items = &mut self.sidebar.active_mut().items;
            match items.get_mut(item_idx) {
                Some(ThreadItem::Assistant {
                    text,
                    prompt,
                    rating: slot,
                    feedback_reason,
                    feedback_tags_open,
                    tool_trace,
                    elapsed_ms,
                    ..
                }) => {
                    *slot = Some(rating);
                    if let Some(ref r) = reason {
                        *feedback_reason = Some(r.clone());
                    }
                    *feedback_tags_open = rating == FeedbackRating::Down && reason.is_none();
                    Some((
                        prompt.clone(),
                        text.clone(),
                        tool_trace.clone(),
                        *elapsed_ms,
                        feedback_reason.clone(),
                    ))
                }
                _ => None,
            }
        }) else {
            return;
        };

        let rec = FeedbackRecord {
            id: uuid::Uuid::new_v4(),
            timestamp: Utc::now(),
            session_id,
            turn_index: item_idx,
            prompt,
            response,
            rating,
            reason: resolved_reason,
            harness: harness_label,
            provider: provider_label,
            model,
            speed_profile: speed_label,
            swarm_profile,
            active_url,
            tool_trace,
            elapsed_ms,
            total_tokens: meter.total_tokens(),
            steps: meter.steps,
            estimated_cost_usd: meter.estimated_cost_usd,
        };
        if self.sidebar.feedback_store.record(rec).is_some() {
            let count = self.sidebar.feedback_store.stats().dpo_pair_count;
            self.sidebar.active_mut().items.push(ThreadItem::Notice {
                text: format!("Saved DPO preference pair ({count} total)"),
                is_error: false,
            });
            self.chat_scroll.scroll_to_bottom();
        }
        self.sync_agent_status_to_engine();
        cx.notify();
    }

    fn export_dpo_dataset(&mut self, cx: &mut Context<Self>) {
        let dest = dirs::download_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("solar-dpo-dataset.jsonl");
        let note = match self.sidebar.feedback_store.export_dpo_dataset(&dest) {
            Ok(n) => format!("Exported {n} DPO pair(s) to {}", dest.display()),
            Err(e) => format!("Failed to export DPO dataset: {e}"),
        };
        let is_error = note.starts_with("Failed");
        self.sidebar.active_mut().items.push(ThreadItem::Notice {
            text: note,
            is_error,
        });
        self.sync_agent_status_to_engine();
        cx.notify();
    }

    fn spawn_agent_session(
        &mut self,
        harness: HarnessKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stop_agent_run(cx);
        self.sidebar.spawn_thread(harness);
        self.sidebar.model_dropdown_open = false;
        self.discover_models_for_active_target(false, cx);
        let handle = self.agent_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.sync_agent_status_to_engine();
        cx.notify();
    }

    fn save_custom_cli_agent(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let name = self.custom_name_input.read(cx).text();
        let bin = self.custom_bin_input.read(cx).text();
        let args = self.custom_args_input.read(cx).text();
        if self
            .sidebar
            .add_and_spawn_custom_agent(name, bin, args)
            .is_some()
        {
            self.custom_name_input.update(cx, |i, cx| i.clear(cx));
            self.custom_bin_input.update(cx, |i, cx| i.clear(cx));
            self.custom_args_input.update(cx, |i, cx| i.clear(cx));
            if let Some(window) = window {
                let handle = self.agent_input.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
        }
        cx.notify();
    }

    fn select_provider_for_chat(
        &mut self,
        provider: ProviderKind,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        {
            let thread = self.sidebar.active_mut();
            thread.config.provider = provider;
            if provider != ProviderKind::CustomOpenAi {
                thread.config.custom_endpoint = None;
            }
            thread.config.model = provider.default_model().to_owned();
            if matches!(
                thread.config.harness,
                HarnessKind::ExternalCli(_) | HarnessKind::CustomCli(_)
            ) {
                thread.config.harness = HarnessKind::Freehand;
                thread.title = provider.label().to_owned();
            }
        }
        self.sidebar.model_dropdown_open = false;
        self.sidebar.providers_open = false;
        self.sidebar.editing_token_provider = None;
        self.discover_models_for_active_target(false, cx);
        if let Some(window) = window {
            let handle = self.agent_input.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    fn select_custom_endpoint(
        &mut self,
        endpoint: CustomOpenAiEndpoint,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        {
            let thread = self.sidebar.active_mut();
            thread.config.provider = ProviderKind::CustomOpenAi;
            thread.config.model = if endpoint.default_model.is_empty() {
                "gpt-4.1".into()
            } else {
                endpoint.default_model.clone()
            };
            thread.config.custom_endpoint = Some(endpoint.clone());
            if matches!(
                thread.config.harness,
                HarnessKind::ExternalCli(_) | HarnessKind::CustomCli(_)
            ) {
                thread.config.harness = HarnessKind::Freehand;
            }
            thread.title = endpoint.name.clone();
        }
        self.sidebar.model_dropdown_open = false;
        self.sidebar.providers_open = false;
        self.sidebar.custom_endpoint_form_open = false;
        self.discover_models_for_active_target(false, cx);
        if let Some(window) = window {
            let handle = self.agent_input.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    fn save_custom_endpoint(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let name = self.endpoint_name_input.read(cx).text();
        let url = self.endpoint_url_input.read(cx).text();
        let model = self.endpoint_model_input.read(cx).text();
        let key = self.endpoint_key_input.read(cx).text();
        if let Some(ep) = self.sidebar.add_custom_endpoint(name, url, model, key) {
            self.endpoint_name_input.update(cx, |i, cx| i.clear(cx));
            self.endpoint_url_input.update(cx, |i, cx| i.clear(cx));
            self.endpoint_model_input.update(cx, |i, cx| i.clear(cx));
            self.endpoint_key_input.update(cx, |i, cx| i.clear(cx));
            self.sidebar.oauth_status = Some(format!(
                "Saved OpenAI-compatible endpoint {} ({}).",
                ep.name, ep.base_url
            ));
            self.select_custom_endpoint(ep, window, cx);
        }
    }

    fn prefill_custom_endpoint(
        &mut self,
        name: &str,
        url: &str,
        model: &str,
        key_hint: &str,
        cx: &mut Context<Self>,
    ) {
        self.endpoint_name_input
            .update(cx, |i, cx| i.set_text(name, cx));
        self.endpoint_url_input
            .update(cx, |i, cx| i.set_text(url, cx));
        self.endpoint_model_input
            .update(cx, |i, cx| i.set_text(model, cx));
        self.endpoint_key_input
            .update(cx, |i, cx| i.set_text(key_hint, cx));
        cx.notify();
    }

    fn discover_models_for_active_target(&mut self, force: bool, cx: &mut Context<Self>) {
        let target = self.sidebar.active_discovery_target();
        let cache_key = target.cache_key();
        if !force
            && matches!(
                self.sidebar.model_catalogs.get(&cache_key),
                Some(ModelCatalogState::Loading | ModelCatalogState::Ready(_))
            )
        {
            return;
        }
        self.sidebar
            .model_catalogs
            .insert(cache_key.clone(), ModelCatalogState::Loading);
        let target_label = target.display_name();
        if force {
            self.sidebar.oauth_status = Some(format!("Discovering models for {target_label}…"));
        }
        let rt = Arc::clone(&self.runtime);
        cx.spawn(async move |this, cx| {
            let res = rt
                .spawn(async move { discover_models_for_target(target).await })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(models) => {
                        let count = models.len();
                        this.sidebar.reconcile_model_for_target(&cache_key, &models);
                        this.sidebar
                            .model_catalogs
                            .insert(cache_key.clone(), ModelCatalogState::Ready(models));
                        if force {
                            this.sidebar.oauth_status = Some(format!(
                                "Discovered {count} model(s) for {target_label}."
                            ));
                        }
                    }
                    Err(err) => {
                        this.sidebar
                            .model_catalogs
                            .insert(cache_key.clone(), ModelCatalogState::Error(err.clone()));
                        if force {
                            this.sidebar.oauth_status = Some(err);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn begin_paste_provider_token(
        &mut self,
        provider: ProviderKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.editing_token_provider = Some(provider);
        self.provider_token_input.update(cx, |i, cx| i.clear(cx));
        let handle = self.provider_token_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    fn save_editing_provider_token(&mut self, cx: &mut Context<Self>) {
        let Some(provider) = self.sidebar.editing_token_provider else {
            return;
        };
        let token = self.provider_token_input.read(cx).text();
        if self.sidebar.save_provider_token(provider, token) {
            self.provider_token_input.update(cx, |i, cx| i.clear(cx));
            self.sidebar.editing_token_provider = None;
            self.sidebar.oauth_status = Some(format!(
                "{} connected & saved securely (mode 0600).",
                provider.label()
            ));
            let thread = self.sidebar.active_mut();
            thread.config.provider = provider;
            thread.config.model = provider.default_model().to_owned();
            if matches!(
                thread.config.harness,
                HarnessKind::ExternalCli(_) | HarnessKind::CustomCli(_)
            ) {
                thread.config.harness = HarnessKind::Freehand;
                thread.title = provider.label().to_owned();
            }
            self.discover_models_for_active_target(true, cx);
        }
        cx.notify();
    }

    fn start_provider_oauth(
        &mut self,
        provider: ProviderKind,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.oauth_status = Some(format!("Starting {} OAuth…", provider.label()));
        let rt = Arc::clone(&self.runtime);
        cx.spawn(async move |this, cx| {
            let launch_res = rt
                .spawn(async move { start_provider_auth(provider).await })
                .await
                .unwrap_or_else(|e| Err(format!("OAuth task failed: {e}")));

            let rx_to_wait = match launch_res {
                Ok(OAuthLaunch::PkceCallback { authorize_url, rx }) => {
                    let _ = this.update(cx, |this, cx| {
                        this.open_new_tab(&authorize_url, cx);
                        this.sidebar.oauth_pending_url = Some(authorize_url.clone());
                        this.sidebar.oauth_status = Some(format!(
                            "Opened {} OAuth in a Solar tab — approve access to connect automatically…",
                            provider.label()
                        ));
                        cx.notify();
                    });
                    Some(rx)
                }
                Ok(OAuthLaunch::DeviceCode {
                    verification_url,
                    user_code,
                    rx,
                }) => {
                    let _ = this.update(cx, |this, cx| {
                        this.open_new_tab(&verification_url, cx);
                        this.sidebar.oauth_pending_url = Some(verification_url.clone());
                        this.sidebar.oauth_status = Some(format!(
                            "{} OAuth opened in a tab · Code: {} — approve to connect automatically…",
                            provider.label(),
                            user_code
                        ));
                        cx.notify();
                    });
                    Some(rx)
                }
                Ok(OAuthLaunch::CliOAuthBridge { record, message }) => {
                    let _ = this.update(cx, |this, cx| {
                        this.sidebar.refresh_auth_store();
                        this.sidebar.editing_token_provider = None;
                        this.sidebar.oauth_pending_url = None;
                        this.sidebar.oauth_status = Some(message.clone());
                        let thread = this.sidebar.active_mut();
                        thread.config.provider = provider;
                        thread.config.model = provider.default_model().to_owned();
                        if matches!(
                            thread.config.harness,
                            HarnessKind::ExternalCli(_) | HarnessKind::CustomCli(_)
                        ) {
                            thread.config.harness = HarnessKind::Freehand;
                            thread.title = provider.label().to_owned();
                        }
                        thread.items.push(ThreadItem::Notice {
                            text: format!(
                                "{} ({}) connected. Ready to chat.",
                                provider.label(),
                                record
                                    .account_label
                                    .as_deref()
                                    .unwrap_or(&record.auth_method)
                            ),
                            is_error: false,
                        });
                        this.discover_models_for_active_target(true, cx);
                        cx.notify();
                    });
                    None
                }
                Ok(OAuthLaunch::WebSignIn { signin_url }) => {
                    let _ = this.update(cx, |this, cx| {
                        this.open_new_tab(&signin_url, cx);
                        this.sidebar.oauth_pending_url = Some(signin_url.clone());
                        this.sidebar.editing_token_provider = Some(provider);
                        this.sidebar.oauth_status = Some(format!(
                            "Opened {} sign-in in a tab. Copy your key/token and paste below.",
                            provider.label()
                        ));
                        this.provider_token_input.update(cx, |i, cx| i.clear(cx));
                        cx.notify();
                    });
                    None
                }
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.sidebar.oauth_status = Some(err);
                        cx.notify();
                    });
                    None
                }
            };

            if let Some(rx) = rx_to_wait {
                let result = rt.spawn(async move { rx.await }).await;
                let _ = this.update(cx, |this, cx| {
                    match result {
                        Ok(Ok(Ok(rec))) => {
                            this.sidebar.refresh_auth_store();
                            this.sidebar.editing_token_provider = None;
                            this.sidebar.oauth_pending_url = None;
                            let via = rec
                                .account_label
                                .as_deref()
                                .unwrap_or(&rec.auth_method);
                            this.sidebar.oauth_status =
                                Some(format!("{} connected via {}!", provider.label(), via));
                            let thread = this.sidebar.active_mut();
                            thread.config.provider = provider;
                            thread.config.model = rec
                                .model_override
                                .clone()
                                .unwrap_or_else(|| provider.default_model().to_owned());
                            if matches!(
                                thread.config.harness,
                                HarnessKind::ExternalCli(_) | HarnessKind::CustomCli(_)
                            ) {
                                thread.config.harness = HarnessKind::Freehand;
                                thread.title = provider.label().to_owned();
                            }
                            thread.items.push(ThreadItem::Notice {
                                text: format!(
                                    "{} OAuth connected ({}). Ready to chat.",
                                    provider.label(),
                                    thread.config.model
                                ),
                                is_error: false,
                            });
                            this.discover_models_for_active_target(true, cx);
                        }
                        Ok(Ok(Err(err))) => {
                            this.sidebar.oauth_status =
                                Some(format!("{} OAuth failed: {err}", provider.label()));
                        }
                        _ => {
                            this.sidebar.oauth_status =
                                Some(format!("{} OAuth session ended.", provider.label()));
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    fn viewport_local_point(&self, window_pos: gpui::Point<gpui::Pixels>) -> Option<(f64, f64)> {
        let bounds = (*self.viewport_bounds.lock().ok()?)?;
        let x: f32 = (window_pos.x - bounds.origin.x).into();
        let y: f32 = (window_pos.y - bounds.origin.y).into();
        if x < 0.0 || y < 0.0 {
            return None;
        }
        Some((x as f64, y as f64))
    }

    fn on_viewport_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.viewport_focus, cx);
        if let Some((x, y)) = self.viewport_local_point(ev.position) {
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            if self.native_mode
                && let Some(aid) = self.active_tab
                && self.native_tabs.contains_key(&aid)
            {
                let btn = match ev.button {
                    MouseButton::Right => cef::MouseButtonType::RIGHT,
                    MouseButton::Middle => cef::MouseButtonType::MIDDLE,
                    _ => cef::MouseButtonType::LEFT,
                };
                let mods = cef_modifiers_from_gpui(&ev.modifiers);
                cef_runtime::tab_send_mouse_click(
                    aid,
                    x.round() as i32,
                    y.round() as i32,
                    btn,
                    false,
                    ev.click_count as i32,
                    mods,
                );
                cef_runtime::tab_set_focus(aid, true);
                return;
            }
            let engine = self.engine.clone();
            let button = match ev.button {
                MouseButton::Right => MouseButtonKind::Right,
                MouseButton::Middle => MouseButtonKind::Middle,
                _ => MouseButtonKind::Left,
            };
            let clicks = ev.click_count as i32;
            self.runtime.spawn(async move {
                let _ = engine
                    .dispatch_mouse(MouseEventType::MousePressed, x, y, button, clicks.max(1))
                    .await;
            });
        }
    }

    fn on_viewport_mouse_up(
        &mut self,
        ev: &MouseUpEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if let Some((x, y)) = self.viewport_local_point(ev.position) {
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            if self.native_mode
                && let Some(aid) = self.active_tab
                && self.native_tabs.contains_key(&aid)
            {
                let btn = match ev.button {
                    MouseButton::Right => cef::MouseButtonType::RIGHT,
                    MouseButton::Middle => cef::MouseButtonType::MIDDLE,
                    _ => cef::MouseButtonType::LEFT,
                };
                let mods = cef_modifiers_from_gpui(&ev.modifiers);
                cef_runtime::tab_send_mouse_click(
                    aid,
                    x.round() as i32,
                    y.round() as i32,
                    btn,
                    true,
                    1,
                    mods,
                );
                return;
            }
            let engine = self.engine.clone();
            let button = match ev.button {
                MouseButton::Right => MouseButtonKind::Right,
                MouseButton::Middle => MouseButtonKind::Middle,
                _ => MouseButtonKind::Left,
            };
            self.runtime.spawn(async move {
                let _ = engine
                    .dispatch_mouse(MouseEventType::MouseReleased, x, y, button, 1)
                    .await;
            });
        }
    }

    fn on_viewport_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if let Some((x, y)) = self.viewport_local_point(ev.position) {
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            if self.native_mode
                && let Some(aid) = self.active_tab
                && self.native_tabs.contains_key(&aid)
            {
                let mods = cef_modifiers_from_gpui(&ev.modifiers);
                cef_runtime::tab_send_mouse_move(aid, x.round() as i32, y.round() as i32, mods);
                return;
            }
            let engine = self.engine.clone();
            self.runtime.spawn(async move {
                let _ = engine
                    .dispatch_mouse(MouseEventType::MouseMoved, x, y, MouseButtonKind::None, 0)
                    .await;
            });
        }
    }

    fn on_viewport_scroll(
        &mut self,
        ev: &ScrollEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if let Some((x, y)) = self.viewport_local_point(ev.position) {
            let delta = ev.delta.pixel_delta(px(28.0));
            let dx: f32 = delta.x.into();
            let dy: f32 = delta.y.into();
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            if self.native_mode
                && let Some(aid) = self.active_tab
                && self.native_tabs.contains_key(&aid)
            {
                let mods = cef_modifiers_from_gpui(&ev.modifiers);
                cef_runtime::tab_send_mouse_wheel(
                    aid,
                    x.round() as i32,
                    y.round() as i32,
                    dx.round() as i32,
                    dy.round() as i32,
                    mods,
                );
                return;
            }
            let engine = self.engine.clone();
            self.runtime.spawn(async move {
                let _ = engine
                    .dispatch_scroll(x, y, -(dx as f64), -(dy as f64))
                    .await;
            });
        }
    }

    fn on_viewport_key_down(
        &mut self,
        ev: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = ev.keystroke.key.clone();
        let key_char = ev.keystroke.key_char.clone();
        let platform = ev.keystroke.modifiers.platform;
        let alt = ev.keystroke.modifiers.alt;
        let ctrl = ev.keystroke.modifiers.control;
        let shift = ev.keystroke.modifiers.shift;
        let primary_cmd = if cfg!(target_os = "macos") {
            platform && !ctrl
        } else {
            ctrl && !alt
        };

        // Handle Cmd+V (macOS) / Ctrl+V (Windows/Linux) paste directly into Chromium viewport
        if primary_cmd && key.eq_ignore_ascii_case("v") {
            if let Some(item) = cx.read_from_clipboard()
                && let Some(text) = item.text()
                && !text.is_empty()
            {
                let engine = self.engine.clone();
                self.runtime.spawn(async move {
                    let _ = engine.insert_text(&text).await;
                });
            }
            return;
        }

        // CDP modifier bitmask: Alt=1, Ctrl=2, Meta=4, Shift=8
        let mut mods = 0;
        if alt {
            mods |= 1;
        }
        if ctrl {
            mods |= 2;
        }
        if platform {
            mods |= 4;
        }
        if shift {
            mods |= 8;
        }

        #[cfg(any(target_os = "windows", target_os = "linux"))]
        if self.native_mode
            && let Some(aid) = self.active_tab
            && self.native_tabs.contains_key(&aid)
            && !primary_cmd
        {
            let cef_mods = cef_modifiers_from_gpui(&ev.keystroke.modifiers);
            let vk = windows_vk_from_key(&key);
            let ch_utf16 = match key.as_str() {
                "enter" | "return" => Some('\r' as u16),
                "space" => Some(' ' as u16),
                "backspace" | "delete" | "tab" | "escape" | "up" | "down" | "left" | "right"
                | "home" | "end" | "pageup" | "pagedown" => None,
                _ => key_char.as_deref().and_then(|s| s.encode_utf16().next()),
            };
            cef_runtime::tab_send_key_event(aid, vk, ch_utf16, cef_mods);
            return;
        }

        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let mapped = match key.as_str() {
                "enter" | "return" => "Enter",
                "backspace" => "Backspace",
                "delete" => "Delete",
                "tab" => "Tab",
                "escape" => "Escape",
                "space" => " ",
                "up" => "ArrowUp",
                "down" => "ArrowDown",
                "left" => "ArrowLeft",
                "right" => "ArrowRight",
                "home" => "Home",
                "end" => "End",
                "pageup" => "PageUp",
                "pagedown" => "PageDown",
                other => other,
            };

            // Explicit Chromium editing commands so Backspace/Delete/Cmd|Ctrl+A/X/C/Z work
            // reliably in every <input>, <textarea>, and contenteditable.
            let commands: Vec<&'static str> = if mapped == "Backspace" {
                if cfg!(target_os = "macos") && platform {
                    vec!["deleteToBeginningOfLine"]
                } else if (cfg!(target_os = "macos") && alt)
                    || (!cfg!(target_os = "macos") && ctrl)
                {
                    vec!["deleteWordBackward"]
                } else {
                    vec!["deleteBackward"]
                }
            } else if mapped == "Delete" {
                if (cfg!(target_os = "macos") && alt)
                    || (!cfg!(target_os = "macos") && ctrl)
                {
                    vec!["deleteWordForward"]
                } else {
                    vec!["deleteForward"]
                }
            } else if primary_cmd {
                match key.to_ascii_lowercase().as_str() {
                    "a" => vec!["selectAll"],
                    "c" => vec!["copy"],
                    "x" => vec!["cut"],
                    "y" if !cfg!(target_os = "macos") => vec!["redo"],
                    "z" if shift => vec!["redo"],
                    "z" => vec!["undo"],
                    _ => vec![],
                }
            } else {
                vec![]
            };

            let effective_text = if mapped == " " {
                Some(" ")
            } else if matches!(
                mapped,
                "Backspace"
                    | "Delete"
                    | "Tab"
                    | "Escape"
                    | "ArrowUp"
                    | "ArrowDown"
                    | "ArrowLeft"
                    | "ArrowRight"
                    | "Home"
                    | "End"
                    | "PageUp"
                    | "PageDown"
            ) || !commands.is_empty()
            {
                None
            } else {
                key_char.as_deref()
            };

            let _ = engine
                .dispatch_key_with_commands(mapped, effective_text, mods, &commands)
                .await;
        });
    }

    // Keyboard action handlers
    fn action_focus_omnibox(
        &mut self,
        _: &FocusOmnibox,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let handle = self.omnibox.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.omnibox.update(cx, |i, cx| i.select_all_text(cx));
    }

    fn action_new_tab(&mut self, _: &NewTab, _window: &mut Window, cx: &mut Context<Self>) {
        self.open_new_tab("solar://newtab", cx);
    }

    fn action_close_tab(&mut self, _: &CloseTab, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(active) = self.active_tab {
            self.close_tab(active, cx);
        }
    }

    fn action_next_tab(&mut self, _: &NextTab, _window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_tab(1, cx);
    }

    fn action_prev_tab(&mut self, _: &PrevTab, _window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_tab(-1, cx);
    }

    fn action_detach_tab(
        &mut self,
        _: &DetachActiveTab,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.detach_active_tab(cx);
    }

    fn action_reopen_closed_tab(
        &mut self,
        _: &ReopenClosedTab,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(url) = self.history.pop_closed_tab() {
            self.open_new_tab(&url, cx);
        }
    }

    fn action_clear_browsing_data(
        &mut self,
        _: &ClearBrowsingData,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.native_mode {
            let _ = cef_runtime::clear_browsing_cookies_for_profile(&self.active_profile_id);
        }
        self.history.clear_all();
        self.permission_decisions.clear();
        self.unlocked_autofill_cache = None;
        self.cached_otp = None;
        self.active_login_draft = None;
        self.inline_autofill = None;
        self.login_banner_notice = Some((
            "Cleared cookies, history & site permissions.".into(),
            false,
            Instant::now(),
        ));
        cx.notify();
    }

    fn action_switch_tab_1(&mut self, _: &SwitchTab1, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab_by_index(0, cx);
    }
    fn action_switch_tab_2(&mut self, _: &SwitchTab2, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab_by_index(1, cx);
    }
    fn action_switch_tab_3(&mut self, _: &SwitchTab3, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab_by_index(2, cx);
    }
    fn action_switch_tab_4(&mut self, _: &SwitchTab4, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab_by_index(3, cx);
    }
    fn action_switch_tab_5(&mut self, _: &SwitchTab5, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab_by_index(4, cx);
    }
    fn action_switch_tab_6(&mut self, _: &SwitchTab6, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab_by_index(5, cx);
    }
    fn action_switch_tab_7(&mut self, _: &SwitchTab7, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab_by_index(6, cx);
    }
    fn action_switch_tab_8(&mut self, _: &SwitchTab8, _: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab_by_index(7, cx);
    }
    fn action_switch_tab_9(&mut self, _: &SwitchTab9, _: &mut Window, cx: &mut Context<Self>) {
        let last = self.tabs.len().saturating_sub(1);
        self.switch_tab_by_index(last, cx);
    }

    fn action_find_in_page(
        &mut self,
        _: &FindInPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.find_bar.open();
        let handle = self.find_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.find_input.update(cx, |i, cx| i.select_all_text(cx));
        cx.notify();
    }

    fn action_find_next(&mut self, _: &FindNext, _window: &mut Window, cx: &mut Context<Self>) {
        if self.find_bar.open {
            self.run_find_in_page(false, cx);
        }
    }

    fn action_find_previous(
        &mut self,
        _: &FindPrevious,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.find_bar.open {
            self.run_find_in_page(true, cx);
        }
    }

    fn action_bookmark_active(
        &mut self,
        _: &BookmarkActiveTab,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.current_active_tab().cloned() {
            self.bookmarks.toggle(&tab.title, &tab.url);
            cx.notify();
        }
    }

    fn action_toggle_bookmarks_bar(
        &mut self,
        _: &ToggleBookmarksBar,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let visible = self.bookmarks.toggle_bar();
        self.profile_settings.bookmarks_bar_visible = visible;
        self.profile_settings
            .save_for_profile(&self.active_profile_id);
        cx.notify();
    }

    fn action_toggle_downloads(
        &mut self,
        _: &ToggleDownloads,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.downloads.toggle_panel();
        if self.downloads.panel_open {
            self.profiles_open = false;
            self.close_passwords_panel(cx);
        }
        cx.notify();
    }

    fn action_toggle_passwords(
        &mut self,
        _: &TogglePasswords,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_passwords_panel(cx);
    }

    fn action_toggle_profiles(
        &mut self,
        _: &ToggleProfiles,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_profiles_panel(cx);
    }

    fn active_user_profile(&self) -> crate::controllers::UserProfile {
        if self.active_profile_id == GUEST_PROFILE_ID {
            crate::controllers::UserProfile::guest_profile()
        } else {
            self.profile_registry
                .profiles()
                .iter()
                .find(|p| p.id == self.active_profile_id)
                .cloned()
                .unwrap_or_else(crate::controllers::UserProfile::default_profile)
        }
    }

    fn toggle_profiles_panel(&mut self, cx: &mut Context<Self>) {
        self.profiles_open = !self.profiles_open;
        if self.profiles_open {
            self.profile_registry = ProfileRegistry::load_default();
            self.sidebar
                .refresh_auth_store_for_profile(&self.active_profile_id);
            self.passwords_open = false;
            self.downloads.panel_open = false;
            self.find_bar.open = false;
            self.inline_autofill = None;
            self.profile_confirm_delete_id = None;
        } else {
            self.profile_edit_open = false;
            self.profile_create_open = false;
            self.profile_confirm_delete_id = None;
        }
        cx.notify();
    }

    fn sync_profile_settings(&mut self) {
        if self.active_profile_id == GUEST_PROFILE_ID {
            return;
        }
        self.profile_settings.bookmarks_bar_visible = self.bookmarks.bar_visible;
        self.profile_settings.sidebar_open = self.sidebar.open;
        self.profile_settings.touch_id_auto_prompt = self.touch_id_auto_prompt;
        let active_cfg = &self.sidebar.active().config;
        self.profile_settings.default_speed_profile = active_cfg.speed_profile;
        self.profile_settings.include_active_tab_context = active_cfg.include_active_tab_context;
        self.profile_settings.use_feedback_optimization = active_cfg.use_feedback_optimization;
        self.profile_settings.default_provider = Some(active_cfg.provider);
        self.profile_settings.default_model = Some(active_cfg.model.clone());
        self.profile_settings.default_harness_slug = encode_harness_slug(&active_cfg.harness);
        self.profile_settings
            .save_for_profile(&self.active_profile_id);
    }

    fn switch_to_profile(
        &mut self,
        target_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next_id = solar_agent::sanitize_profile_id(&target_id);
        if next_id == self.active_profile_id {
            self.profiles_open = false;
            cx.notify();
            return;
        }
        let outgoing_id = self.active_profile_id.clone();
        if outgoing_id != GUEST_PROFILE_ID {
            self.sync_profile_settings();
            self.persist_session();
        }
        self.stop_agent_run(cx);

        if self.native_mode {
            let old_tabs: Vec<TabId> = self.native_tabs.keys().copied().collect();
            for tid in old_tabs {
                cef_runtime::tab_close(tid);
            }
            self.native_tabs.clear();
        }
        for (_, img) in self.tab_frames.drain() {
            cx.drop_image(img, None);
        }
        self.current_frame = None;
        self.tab_nav_caps.clear();
        self.pending_native_navs.clear();
        self.autofill_banner = None;
        self.inline_autofill = None;
        self.save_login_banner = None;
        self.active_login_draft = None;
        self.active_saved_accounts.clear();
        self.unlocked_autofill_cache = None;
        self.cached_otp = None;
        self.permission_decisions.clear();
        self.dismissed_autofill_hosts.clear();
        self.tab_context_menu = None;
        self.tab_drop_hint = None;

        if outgoing_id == GUEST_PROFILE_ID {
            cef_runtime::drop_profile_request_context(GUEST_PROFILE_ID);
            ProfileRegistry::cleanup_guest_dir();
        }

        self.profile_registry = ProfileRegistry::load_default();
        if next_id != GUEST_PROFILE_ID && !self.profile_registry.set_active(&next_id) {
            return;
        }
        solar_agent::set_active_profile_id(&next_id);
        self.active_profile_id = next_id.clone();
        self.profile_settings = ProfileSettings::load_for_profile(&next_id);
        self.bookmarks = BookmarkController::load_for_profile(&next_id);
        self.bookmarks.bar_visible = self.profile_settings.bookmarks_bar_visible;
        self.history = HistoryController::load_for_profile(&next_id);
        self.touch_id_auto_prompt = self.profile_settings.touch_id_auto_prompt;
        self.sidebar =
            AgentSidebarState::load_for_profile(&next_id, Some(&self.profile_settings));
        self.sidebar_running_flag.store(false, Ordering::Relaxed);
        self.profiles_open = false;
        self.profile_edit_open = false;
        self.profile_create_open = false;
        self.profile_confirm_delete_id = None;
        self.profile_edit_color = self.active_user_profile().color;

        let next_mode = match self.profile_settings.theme_pref {
            ProfileThemePref::System => {
                self.theme_pinned = false;
                ThemeMode::from_appearance(window.appearance())
            }
            ProfileThemePref::Dark => {
                self.theme_pinned = true;
                ThemeMode::Dark
            }
            ProfileThemePref::Light => {
                self.theme_pinned = true;
                ThemeMode::Light
            }
        };
        self.apply_theme_mode(next_mode, cx);

        let session = SavedSession::load_for_profile(&next_id);
        self.pane_layout = PaneLayoutState::from_saved(&session.pane_sizes);

        let fresh_tab = TabInfo {
            id: TabId::new(),
            title: "Start Page".into(),
            url: "solar://newtab".into(),
            is_loading: false,
            lifecycle: TabLifecycle::Active,
            target_id: None,
            session_id: None,
            last_active_at: Utc::now(),
            pinned: false,
            muted: false,
            color: None,
            group_id: None,
        };
        let fid = fresh_tab.id;
        self.tabs = vec![fresh_tab];
        self.tab_groups.clear();
        self.active_tab = Some(fid);
        self.omnibox.update(cx, |i, cx| i.clear(cx));

        if self.profile_settings.startup_restore_session
            && next_id != GUEST_PROFILE_ID
            && session.tabs.iter().any(|t| t.url != "solar://newtab")
        {
            self.restore_saved_session(window, cx);
        } else {
            let home = self.profile_settings.home_url.trim().to_owned();
            if !home.is_empty() && home != "solar://newtab" {
                self.navigate_to(home, cx);
            }
            self.sync_native_tabs_to_engine();
            if self.native_mode {
                self.drain_pending_native_navs(window, cx);
            }
        }
        cx.notify();
    }

    fn open_profile_in_new_window(&mut self, profile_id: String, cx: &mut Context<Self>) {
        let target_id = solar_agent::sanitize_profile_id(&profile_id);
        let rt = Arc::clone(&self.runtime);
        let detached_engine = if self.native_mode {
            let status = self.engine_status.clone();
            let debug_port = status.debug_port.unwrap_or(0);
            let version = status.browser_version;
            let profile = std::path::PathBuf::from(status.profile_dir);
            rt.block_on(BrowserEngine::new_detached_native(
                debug_port, version, profile,
            ))
        } else {
            self.engine.clone()
        };
        let bounds = Bounds::centered(None, size(px(1360.0), px(880.0)), cx);
        let target_settings = ProfileSettings::load_for_profile(&target_id);
        let forced = match target_settings.theme_pref {
            ProfileThemePref::System => None,
            ProfileThemePref::Dark => Some(ThemeMode::Dark),
            ProfileThemePref::Light => Some(ThemeMode::Light),
        };
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_background: WindowBackgroundAppearance::Blurred,
                titlebar: Some(TitlebarOptions {
                    title: Some("Solar".into()),
                    appears_transparent: cfg!(target_os = "macos"),
                    traffic_light_position: if cfg!(target_os = "macos") {
                        Some(point(px(16.0), px(15.0)))
                    } else {
                        None
                    },
                }),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    let mut browser = SolarBrowser::new_for_profile(
                        rt,
                        detached_engine,
                        target_id,
                        forced,
                        window,
                        cx,
                    );
                    browser.restore_saved_session(window, cx);
                    browser.focus_handle(cx).focus(window, cx);
                    browser
                })
            },
        )
        .detach_and_log_err(cx);
        self.profiles_open = false;
        cx.notify();
    }

    fn action_touch_id_autofill(
        &mut self,
        _: &TouchIdAutofill,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.trigger_touch_id_autofill(cx);
    }

    fn toggle_passwords_panel(&mut self, cx: &mut Context<Self>) {
        if self.passwords_open {
            self.close_passwords_panel(cx);
        } else {
            self.inline_autofill = None;
            self.passwords_open = true;
            self.profiles_open = false;
            self.downloads.panel_open = false;
            self.find_bar.open = false;
            self.passwords_touch_id = check_touch_id_availability();
            self.passwords_managers = detect_available_managers();
            self.passwords_status = None;
            cx.notify();
        }
    }

    fn close_passwords_panel(&mut self, cx: &mut Context<Self>) {
        self.passwords_open = false;
        self.passwords_matches.clear();
        self.password_secret_input.update(cx, |i, cx| i.clear(cx));
        cx.notify();
    }

    fn active_http_host(&self) -> Option<String> {
        self.current_active_tab()
            .and_then(|t| extract_host(&t.url))
    }

    fn maybe_poll_login_form(&self) {
        let Some(tab) = self.current_active_tab() else {
            return;
        };
        if tab.is_loading || (!tab.url.starts_with("http://") && !tab.url.starts_with("https://")) {
            return;
        }
        if self.login_poll_in_flight.swap(true, Ordering::AcqRel) {
            return;
        }
        let engine = self.engine.clone();
        let tx = self.password_events_tx.clone();
        let in_flight = Arc::clone(&self.login_poll_in_flight);
        self.runtime.spawn(async move {
            let eval_res = engine.evaluate_js(login_detector_poll_js()).await;
            in_flight.store(false, Ordering::Release);
            let Ok(val) = eval_res else {
                return;
            };
            for sig in parse_login_signals(&val) {
                match sig.kind {
                    LoginSignalKind::FormDetected => {
                        let url_for_lookup = sig.url.clone();
                        let saved_accounts = tokio::task::spawn_blocking(move || {
                            list_saved_accounts_for_url(&url_for_lookup)
                        })
                        .await
                        .unwrap_or_default();
                        let _ = tx.send(PasswordUiEvent::LoginFormDetected {
                            host: sig.host,
                            url: sig.url,
                            has_user_input: sig.has_user_input,
                            has_pass_input: sig.has_pass_input,
                            saved_accounts,
                        });
                    }
                    LoginSignalKind::InputFocused => {
                        let url_for_lookup = sig.url.clone();
                        let saved_accounts = tokio::task::spawn_blocking(move || {
                            list_saved_accounts_for_url(&url_for_lookup)
                        })
                        .await
                        .unwrap_or_default();
                        let _ = tx.send(PasswordUiEvent::LoginInputFocused {
                            host: sig.host,
                            url: sig.url,
                            field_kind: sig.field_kind.unwrap_or(LoginFieldKind::Password),
                            rect: sig.rect.unwrap_or(InputRect {
                                x: 24.0,
                                y: 24.0,
                                width: 240.0,
                                height: 34.0,
                            }),
                            saved_accounts,
                        });
                    }
                    LoginSignalKind::InputBlurred => {
                        let _ = tx.send(PasswordUiEvent::LoginInputBlurred);
                    }
                    LoginSignalKind::DraftUpdated => {
                        let _ = tx.send(PasswordUiEvent::DraftUpdated {
                            host: sig.host,
                            url: sig.url,
                            username: sig.username,
                            password: sig.password,
                        });
                    }
                    LoginSignalKind::CredentialsSubmitted => {
                        let _ = tx.send(PasswordUiEvent::CredentialsSubmitted {
                            host: sig.host,
                            username: sig.username,
                            password: sig.password,
                        });
                    }
                }
            }
        });
    }

    fn handle_login_form_detected(
        &mut self,
        host: String,
        url: String,
        has_user_input: bool,
        has_pass_input: bool,
        saved_accounts: Vec<SavedAccountHint>,
    ) {
        if self.passwords_open || self.dismissed_autofill_hosts.contains(&host) {
            return;
        }
        // Two-step sign-in convenience: if the user already unlocked via Touch ID within 90s,
        // automatically fill the password step without prompting Touch ID a second time.
        if has_pass_input
            && !has_user_input
            && let Some((ref cached_host, ref cred, at)) = self.unlocked_autofill_cache
            && at.elapsed() < Duration::from_secs(120)
            && host_candidates_for_url(&url)
                .iter()
                .any(|c| c == cached_host || c == &cred.host)
        {
            let engine = self.engine.clone();
            let tx = self.password_events_tx.clone();
            let js = build_autofill_js(&cred.username, &cred.password);
            let who = if cred.username.is_empty() {
                "login".to_owned()
            } else {
                cred.username.clone()
            };
            let mgr = cred.manager.label();
            let cached_copy = cred.clone();
            let ch = cached_host.clone();
            self.runtime.spawn(async move {
                let eval_res = engine.evaluate_js(&js).await;
                let (_, filled_pass) = parse_autofill_eval(&eval_res);
                if filled_pass {
                    let _ = tx.send(PasswordUiEvent::AutofillFinished {
                        status: format!("Auto-filled password for {who} from {mgr}."),
                        is_error: false,
                        matches: vec![cached_copy],
                        cache_host: Some(ch),
                    });
                }
            });
            return;
        }
        let Some(first) = saved_accounts.into_iter().next() else {
            return;
        };
        if self.save_login_banner.is_none() {
            self.autofill_banner = Some(AutofillBannerState {
                host,
                account: first,
                has_user_input,
                has_pass_input,
            });
        }
    }

    fn trigger_save_banner_to_onepassword(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.save_login_banner.clone() else {
            return;
        };
        if self.passwords_busy {
            return;
        }
        self.passwords_busy = true;
        let tx = self.password_events_tx.clone();
        self.runtime.spawn(async move {
            let host = pending.host.clone();
            let user = if pending.username.trim().is_empty() {
                "account".to_owned()
            } else {
                pending.username.trim().to_owned()
            };
            let pass = pending.password.clone();
            let h_save = host.clone();
            let u_save = user.clone();
            let res = tokio::task::spawn_blocking(move || {
                save_onepassword_credential(&h_save, &u_save, &pass)
            })
            .await
            .unwrap_or_else(|e| Err(format!("1Password save failed: {e}")));
            let (status, is_error) = match res {
                Ok(()) => (format!("Saved {user} for {host} to 1Password."), false),
                Err(e) => (e, true),
            };
            let _ = tx.send(PasswordUiEvent::BannerSaveFinished { status, is_error });
        });
        cx.notify();
    }

    fn trigger_onepassword_autofill(&mut self, url: String, host: String, cx: &mut Context<Self>) {
        if self.passwords_busy {
            return;
        }
        self.passwords_busy = true;
        self.login_banner_notice = Some((format!("1Password · Touch ID for {host}…"), false, Instant::now()));
        let engine = self.engine.clone();
        let tx = self.password_events_tx.clone();
        self.runtime.spawn(async move {
            let lookup_url = url.clone();
            let res = tokio::task::spawn_blocking(move || lookup_onepassword_only_for_url(&lookup_url))
                .await
                .unwrap_or_else(|e| Err(format!("1Password lookup failed: {e}")));
            let matches = match res {
                Ok(m) => m,
                Err(err) => {
                    let _ = tx.send(PasswordUiEvent::AutofillFinished {
                        status: err,
                        is_error: true,
                        matches: Vec::new(),
                        cache_host: None,
                    });
                    return;
                }
            };
            if matches.is_empty() {
                let _ = tx.send(PasswordUiEvent::AutofillFinished {
                    status: format!("No login for {host} found in 1Password."),
                    is_error: false,
                    matches: Vec::new(),
                    cache_host: None,
                });
                return;
            }
            let first = &matches[0];
            let js = build_autofill_js(&first.username, &first.password);
            let eval_res = engine.evaluate_js(&js).await;
            let (filled_user, filled_pass) = parse_autofill_eval(&eval_res);
            let who = if first.username.is_empty() {
                "login".to_owned()
            } else {
                first.username.clone()
            };
            let status = if filled_user || filled_pass {
                format!("Autofilled {who} from 1Password.")
            } else {
                format!("Unlocked {} login(s) from 1Password.", matches.len())
            };
            let _ = tx.send(PasswordUiEvent::AutofillFinished {
                status,
                is_error: false,
                matches,
                cache_host: Some(host),
            });
        });
        cx.notify();
    }

    fn trigger_otp_autofill(&mut self, url: String, host: String, cx: &mut Context<Self>) {
        if let Some((cached_host, code, at)) = self.cached_otp.clone()
            && at.elapsed() < Duration::from_secs(120)
            && host_candidates_for_url(&url)
                .iter()
                .any(|c| c == &cached_host)
        {
            let engine = self.engine.clone();
            let tx = self.password_events_tx.clone();
            self.inline_autofill = None;
            self.runtime.spawn(async move {
                let _ = engine.evaluate_js(&build_fill_otp_js(&code)).await;
                let _ = tx.send(PasswordUiEvent::BannerSaveFinished {
                    status: "Filled 2FA code from 1Password.".to_owned(),
                    is_error: false,
                });
            });
            cx.notify();
            return;
        }
        if self.passwords_busy {
            return;
        }
        self.passwords_busy = true;
        let engine = self.engine.clone();
        let tx = self.password_events_tx.clone();
        self.runtime.spawn(async move {
            let lookup_url = url.clone();
            let res = tokio::task::spawn_blocking(move || lookup_onepassword_only_for_url(&lookup_url))
                .await
                .unwrap_or_else(|e| Err(format!("1Password OTP lookup failed: {e}")));
            if let Ok(matches) = res
                && let Some(otp) = matches.iter().find_map(|c| c.otp.clone())
            {
                let _ = engine.evaluate_js(&build_fill_otp_js(&otp)).await;
                let _ = tx.send(PasswordUiEvent::AutofillFinished {
                    status: format!("Filled 2FA code for {host} from 1Password."),
                    is_error: false,
                    matches,
                    cache_host: Some(host),
                });
            } else {
                let _ = tx.send(PasswordUiEvent::AutofillFinished {
                    status: format!("No 2FA code found for {host} in 1Password."),
                    is_error: true,
                    matches: Vec::new(),
                    cache_host: None,
                });
            }
        });
        cx.notify();
    }

    fn trigger_suggest_strong_password(&mut self, host: String, cx: &mut Context<Self>) {
        let generated = generate_strong_password();
        let username = self
            .active_login_draft
            .as_ref()
            .map(|(_, d)| d.username.clone())
            .unwrap_or_default();
        self.inline_autofill = None;
        self.save_login_banner = Some(PendingSaveLogin {
            host,
            username,
            password: generated.clone(),
        });
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let _ = engine
                .evaluate_js(&build_fill_generated_password_js(&generated))
                .await;
        });
        cx.notify();
    }

    fn trigger_save_banner_login(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.save_login_banner.clone() else {
            return;
        };
        if self.passwords_busy {
            return;
        }
        self.passwords_busy = true;
        let tx = self.password_events_tx.clone();
        self.runtime.spawn(async move {
            let host = pending.host.clone();
            let user = if pending.username.trim().is_empty() {
                "account".to_owned()
            } else {
                pending.username.trim().to_owned()
            };
            let pass = pending.password.clone();
            let h_save = host.clone();
            let u_save = user.clone();
            let res =
                tokio::task::spawn_blocking(move || save_keychain_credential(&h_save, &u_save, &pass))
                    .await
                    .unwrap_or_else(|e| Err(format!("Save task failed: {e}")));
            let (status, is_error) = match res {
                Ok(()) => (
                    format!("Saved {user} for {host} to macOS Keychain."),
                    false,
                ),
                Err(e) => (e, true),
            };
            let _ = tx.send(PasswordUiEvent::BannerSaveFinished { status, is_error });
        });
        cx.notify();
    }

    fn trigger_touch_id_autofill(&mut self, cx: &mut Context<Self>) {
        if self.passwords_busy {
            return;
        }
        let Some(active_tab) = self.current_active_tab().cloned() else {
            return;
        };
        let Some(host) = extract_host(&active_tab.url) else {
            self.passwords_status = Some((
                "Navigate to an http/https site to autofill saved logins.".to_owned(),
                true,
            ));
            cx.notify();
            return;
        };
        let active_url = active_tab.url;
        // Fast path: if Touch ID already unlocked this site within 120s, fill instantaneously (<5ms).
        if let Some((cached_host, cached_cred, at)) = self.unlocked_autofill_cache.clone()
            && at.elapsed() < Duration::from_secs(120)
            && host_candidates_for_url(&active_url)
                .iter()
                .any(|c| c == &cached_host || c == &cached_cred.host)
        {
            self.passwords_busy = true;
            let engine = self.engine.clone();
            let tx = self.password_events_tx.clone();
            let js = build_autofill_js(&cached_cred.username, &cached_cred.password);
            let who = if cached_cred.username.is_empty() {
                "login".to_owned()
            } else {
                cached_cred.username.clone()
            };
            self.runtime.spawn(async move {
                let eval_res = engine.evaluate_js(&js).await;
                let (filled_user, filled_pass) = parse_autofill_eval(&eval_res);
                let (status, is_error) = if filled_user || filled_pass {
                    (
                        format!("Instant-filled {who} (Touch ID session active)."),
                        false,
                    )
                } else {
                    ("No login inputs visible on page.".to_owned(), true)
                };
                let _ = tx.send(PasswordUiEvent::AutofillFinished {
                    status,
                    is_error,
                    matches: vec![cached_cred],
                    cache_host: Some(cached_host),
                });
            });
            cx.notify();
            return;
        }
        self.passwords_busy = true;
        self.passwords_status = Some((format!("Waiting for Touch ID to unlock {host}…"), false));
        if !self.passwords_open {
            self.login_banner_notice = Some((format!("Touch ID for {host}…"), false, Instant::now()));
        }
        let engine = self.engine.clone();
        let tx = self.password_events_tx.clone();
        self.runtime.spawn(async move {
            let reason = format!("Unlock and autofill passwords for {host}");
            let lookup_url = active_url.clone();
            let unlocked = tokio::task::spawn_blocking(move || {
                unlock_and_lookup_credentials_for_url(&lookup_url, &reason)
            })
            .await
            .unwrap_or_else(|e| Err(format!("Touch ID task failed: {e}")));
            let matches = match unlocked {
                Ok(m) => m,
                Err(err) => {
                    let _ = tx.send(PasswordUiEvent::AutofillFinished {
                        status: err,
                        is_error: true,
                        matches: Vec::new(),
                        cache_host: None,
                    });
                    return;
                }
            };
            if matches.is_empty() {
                let _ = tx.send(PasswordUiEvent::AutofillFinished {
                    status: format!(
                        "No saved web login for {host}. Sign in once or save below to unlock with Touch ID."
                    ),
                    is_error: false,
                    matches: Vec::new(),
                    cache_host: None,
                });
                return;
            }
            let first = &matches[0];
            let js = build_autofill_js(&first.username, &first.password);
            let eval_res = engine.evaluate_js(&js).await;
            let (filled_user, filled_pass) = parse_autofill_eval(&eval_res);
            let who = if first.username.is_empty() {
                "login".to_owned()
            } else {
                first.username.clone()
            };
            let status = if filled_user || filled_pass {
                format!(
                    "Autofilled {who} from {} via Touch ID.",
                    first.manager.label()
                )
            } else if let Err(e) = eval_res {
                format!(
                    "Unlocked {} match(es), but could not reach page inputs ({e}).",
                    matches.len()
                )
            } else {
                format!(
                    "No login inputs visible on page — unlocked {} match(es).",
                    matches.len()
                )
            };
            let _ = tx.send(PasswordUiEvent::AutofillFinished {
                status,
                is_error: false,
                matches,
                cache_host: Some(host),
            });
        });
        cx.notify();
    }

    fn fill_unlocked_credential(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(cred) = self.passwords_matches.get(idx).cloned() else {
            return;
        };
        let engine = self.engine.clone();
        let tx = self.password_events_tx.clone();
        let existing_matches = self.passwords_matches.clone();
        self.passwords_busy = true;
        self.runtime.spawn(async move {
            let js = build_autofill_js(&cred.username, &cred.password);
            let eval_res = engine.evaluate_js(&js).await;
            let (filled_user, filled_pass) = parse_autofill_eval(&eval_res);
            let who = if cred.username.is_empty() {
                "login".to_owned()
            } else {
                cred.username.clone()
            };
            let (status, is_error) = if filled_user || filled_pass {
                (
                    format!("Filled {who} from {}.", cred.manager.label()),
                    false,
                )
            } else if let Err(e) = eval_res {
                (format!("Could not autofill page inputs: {e}"), true)
            } else {
                ("No visible login inputs found on the active page.".to_owned(), true)
            };
            let _ = tx.send(PasswordUiEvent::AutofillFinished {
                status,
                is_error,
                matches: existing_matches,
                cache_host: Some(cred.host),
            });
        });
        cx.notify();
    }

    fn trigger_save_keychain_credential(&mut self, cx: &mut Context<Self>) {
        if self.passwords_busy {
            return;
        }
        let Some(host) = self.active_http_host() else {
            self.passwords_status = Some((
                "Open an http/https site first to save a login.".to_owned(),
                true,
            ));
            cx.notify();
            return;
        };
        let username = self.password_user_input.read(cx).text().trim().to_owned();
        let password = self.password_secret_input.read(cx).text();
        if username.is_empty() || password.is_empty() {
            self.passwords_status = Some((
                "Enter both a username/email and password to save.".to_owned(),
                true,
            ));
            cx.notify();
            return;
        }
        self.passwords_busy = true;
        let vault_name = if cfg!(target_os = "macos") {
            "macOS Keychain"
        } else if cfg!(target_os = "windows") {
            "Windows Credential Manager"
        } else {
            "Linux Secret Service"
        };
        self.passwords_status = Some((
            if cfg!(target_os = "macos") {
                format!("Confirm with Touch ID to save login for {host}…")
            } else {
                format!("Saving login for {host} to {vault_name}…")
            },
            false,
        ));
        let tx = self.password_events_tx.clone();
        self.runtime.spawn(async move {
            let reason = format!("Save login for {host} to {vault_name}");
            let auth_res = tokio::task::spawn_blocking(move || authenticate_touch_id(&reason))
                .await
                .unwrap_or_else(|e| Err(format!("Authentication task failed: {e}")));
            if let Err(err) = auth_res {
                let _ = tx.send(PasswordUiEvent::SaveFinished {
                    status: err,
                    is_error: true,
                });
                return;
            }
            let h = host.clone();
            let u = username.clone();
            let save_res = tokio::task::spawn_blocking(move || {
                save_keychain_credential(&h, &u, &password)
            })
            .await
            .unwrap_or_else(|e| Err(format!("Save task failed: {e}")));
            let (status, is_error) = match save_res {
                Ok(()) => (
                    format!("Saved {username} for {host} to {vault_name}."),
                    false,
                ),
                Err(e) => (e, true),
            };
            let _ = tx.send(PasswordUiEvent::SaveFinished { status, is_error });
        });
        cx.notify();
    }

    fn action_reload(&mut self, _: &ReloadTab, _window: &mut Window, _cx: &mut Context<Self>) {
        self.reload();
    }

    fn action_hard_reload(
        &mut self,
        _: &HardReloadTab,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if self.native_mode
            && let Some(aid) = self.active_tab
            && self.native_tabs.contains_key(&aid)
        {
            cef_runtime::tab_reload_ignore_cache(aid);
        } else {
            self.reload();
        }
    }

    fn action_print(&mut self, _: &PrintPage, _window: &mut Window, _cx: &mut Context<Self>) {
        if self.native_mode
            && let Some(aid) = self.active_tab
            && self.native_tabs.contains_key(&aid)
        {
            cef_runtime::tab_print(aid);
        }
    }

    fn action_zoom_in(&mut self, _: &ZoomIn, _window: &mut Window, _cx: &mut Context<Self>) {
        if self.native_mode
            && let Some(aid) = self.active_tab
            && self.native_tabs.contains_key(&aid)
        {
            cef_runtime::tab_zoom_delta(aid, 0.5);
        }
    }

    fn action_zoom_out(&mut self, _: &ZoomOut, _window: &mut Window, _cx: &mut Context<Self>) {
        if self.native_mode
            && let Some(aid) = self.active_tab
            && self.native_tabs.contains_key(&aid)
        {
            cef_runtime::tab_zoom_delta(aid, -0.5);
        }
    }

    fn action_zoom_reset(&mut self, _: &ZoomReset, _window: &mut Window, _cx: &mut Context<Self>) {
        if self.native_mode
            && let Some(aid) = self.active_tab
            && self.native_tabs.contains_key(&aid)
        {
            cef_runtime::tab_zoom_reset(aid);
        }
    }

    fn action_back(&mut self, _: &NavigateBack, _window: &mut Window, _cx: &mut Context<Self>) {
        self.go_back();
    }

    fn action_forward(
        &mut self,
        _: &NavigateForward,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.go_forward();
    }

    fn action_toggle_sidebar(
        &mut self,
        _: &ToggleSidebar,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.open = !self.sidebar.open;
        self.sync_profile_settings();
        cx.notify();
    }

    fn action_toggle_theme(
        &mut self,
        _: &ToggleTheme,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_theme(cx);
    }

    fn action_toggle_devtools(
        &mut self,
        _: &ToggleDevTools,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if self.native_mode
            && let Some(aid) = self.active_tab
            && self.native_tabs.contains_key(&aid)
        {
            cef_runtime::tab_show_dev_tools(aid);
        }
    }

    fn action_quit(&mut self, _: &QuitApp, _window: &mut Window, cx: &mut Context<Self>) {
        cx.quit();
    }

    /// Unified translucent Liquid Glass tab bar sitting over macOS vibrancy.
    /// Supports Chrome-style collapsible Tab Groups, per-tab/per-group colors, right-click menus,
    /// middle-click close, drag-to-reorder (edges), and drag-onto-tab automatic grouping (center).
    fn render_tab_bar(
        &self,
        theme: SolarTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tabs = self.tabs.clone();
        let active_tab = self.active_tab;
        let dark = self.theme_mode == ThemeMode::Dark;
        let drop_hint = self.tab_drop_hint;
        let group_map: HashMap<TabGroupId, TabGroup> =
            self.tab_groups.iter().cloned().map(|g| (g.id, g)).collect();
        let mut group_counts: HashMap<TabGroupId, usize> = HashMap::new();
        for t in &tabs {
            if let Some(gid) = t.group_id {
                *group_counts.entry(gid).or_insert(0) += 1;
            }
        }
        let bg_count = tabs
            .iter()
            .filter(|t| {
                Some(t.id) != active_tab
                    && (t.target_id.is_some() || self.native_tabs.contains_key(&t.id))
            })
            .count();

        let mut strip_items: Vec<gpui::AnyElement> = Vec::with_capacity(tabs.len() + group_map.len());
        let mut rendered_group_headers: HashSet<TabGroupId> = HashSet::new();

        for tab in tabs {
            let is_active = Some(tab.id) == active_tab;
            let tab_id = tab.id;
            let tab_group = tab.group_id.and_then(|gid| group_map.get(&gid).cloned());

            if let Some(ref grp) = tab_group
                && rendered_group_headers.insert(grp.id)
            {
                let gid = grp.id;
                let count = group_counts.get(&gid).copied().unwrap_or(1);
                let dot_color = rgb(grp.color.swatch_rgb(dark));
                let chip_bg = rgba(if drop_hint == Some(TabDropHint::JoinGroup(gid)) {
                    grp.color.active_tint_rgba(dark)
                } else {
                    grp.color.tint_rgba(dark)
                });
                let chip_border: Hsla = rgba(grp.color.border_rgba(dark)).into();
                let chip_label = if grp.name.trim().is_empty() {
                    if grp.collapsed {
                        format!("Group · {count}")
                    } else {
                        "Group".to_owned()
                    }
                } else if grp.collapsed {
                    format!("{} · {count}", grp.name.trim())
                } else {
                    grp.name.trim().to_owned()
                };

                let header = div()
                    .id(("tab-group-chip", gid.0.as_u128() as usize))
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_shrink_0()
                    .h(px(24.0))
                    .max_w(px(148.0))
                    .px(px(8.0))
                    .gap(px(5.0))
                    .rounded(theme.radius_sm())
                    .bg(chip_bg)
                    .border_1()
                    .border_color(if drop_hint == Some(TabDropHint::JoinGroup(gid)) {
                        theme.accent
                    } else {
                        chip_border
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_group_collapsed(gid, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_group_context_menu(gid, ev.position, window, cx);
                        }),
                    )
                    .on_drag_move(cx.listener(
                        move |this, ev: &DragMoveEvent<DraggedTab>, _, cx| {
                            if !ev.bounds.contains(&ev.event.position) {
                                return;
                            }
                            let next = Some(TabDropHint::JoinGroup(gid));
                            if this.tab_drop_hint != next {
                                this.tab_drop_hint = next;
                                cx.notify();
                            }
                        },
                    ))
                    .on_drop(cx.listener(move |this, dragged: &DraggedTab, _, cx| {
                        this.handle_tab_drop_on_group(dragged.tab_id, gid, cx);
                    }))
                    .child(div().size(px(7.0)).flex_shrink_0().rounded_full().bg(dot_color))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.0))
                            .text_color(theme.text_primary)
                            .child(chip_label),
                    );
                strip_items.push(header.into_any_element());
            }

            if tab_group.as_ref().is_some_and(|g| g.collapsed) && !is_active {
                continue;
            }

            let effective_color = tab.color.or_else(|| tab_group.as_ref().map(|g| g.color));
            let label: String = tab.title.chars().take(24).collect();
            let drag_payload = DraggedTab {
                tab_id,
                title: tab.title.clone(),
                swatch_rgb: effective_color.map(|c| c.swatch_rgb(dark)),
                theme_mode: self.theme_mode,
            };
            let is_drop_before = drop_hint == Some(TabDropHint::InsertBefore(tab_id));
            let is_drop_after = drop_hint == Some(TabDropHint::InsertAfter(tab_id));
            let is_drop_group = drop_hint == Some(TabDropHint::GroupWith(tab_id));

            let mut pill = div()
                .id(("tab", tab.id.0.as_u128() as usize))
                .relative()
                .flex()
                .flex_row()
                .items_center()
                .h(px(28.0))
                .rounded(theme.radius_pill())
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.tab_context_menu = None;
                        if this.active_tab != Some(tab_id) {
                            this.switch_tab(tab_id, cx);
                            if this.native_mode {
                                this.drain_pending_native_navs(window, cx);
                            }
                        }
                    }),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.active_tab != Some(tab_id) {
                        this.switch_tab(tab_id, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.close_tab(tab_id, cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.open_tab_context_menu(tab_id, ev.position, cx);
                    }),
                )
                .on_drag(drag_payload, |drag, _, _, cx| cx.new(|_| drag.clone()))
                .on_drag_move(cx.listener(
                    move |this, ev: &DragMoveEvent<DraggedTab>, _, cx| {
                        if !ev.bounds.contains(&ev.event.position) {
                            return;
                        }
                        if ev.drag(cx).tab_id == tab_id {
                            if this.tab_drop_hint.is_some() {
                                this.tab_drop_hint = None;
                                cx.notify();
                            }
                            return;
                        }
                        let width: f32 = ev.bounds.size.width.into();
                        let rel_x: f32 = (ev.event.position.x - ev.bounds.origin.x).into();
                        let frac = if width > 1.0 {
                            (rel_x / width).clamp(0.0, 1.0)
                        } else {
                            0.5
                        };
                        let next = Some(if frac < 0.25 {
                            TabDropHint::InsertBefore(tab_id)
                        } else if frac > 0.75 {
                            TabDropHint::InsertAfter(tab_id)
                        } else {
                            TabDropHint::GroupWith(tab_id)
                        });
                        if this.tab_drop_hint != next {
                            this.tab_drop_hint = next;
                            cx.notify();
                        }
                    },
                ))
                .on_drop(cx.listener(move |this, dragged: &DraggedTab, _, cx| {
                    this.handle_tab_drop(dragged.tab_id, tab_id, cx);
                }));

            pill = if tab.pinned {
                pill.min_w(px(36.0))
                    .max_w(px(44.0))
                    .px(px(8.0))
                    .justify_center()
                    .gap(px(4.0))
            } else {
                pill.min_w(px(72.0))
                    .max_w(px(210.0))
                    .pl(px(10.0))
                    .pr(px(6.0))
                    .gap(px(5.0))
            };

            if is_drop_group {
                pill = pill
                    .bg(theme.accent_soft)
                    .border_1()
                    .border_color(theme.accent)
                    .shadow(theme.glass_pill_shadow());
            } else if let Some(color) = tab.color {
                pill = pill
                    .bg(rgba(if is_active {
                        color.active_tint_rgba(dark)
                    } else {
                        color.tint_rgba(dark)
                    }))
                    .border_1()
                    .border_color(rgba(color.border_rgba(dark)));
                if is_active {
                    pill = pill.shadow(theme.glass_pill_shadow());
                }
            } else if let Some(ref grp) = tab_group {
                pill = if is_active {
                    pill.bg(rgba(grp.color.active_tint_rgba(dark)))
                        .border_1()
                        .border_color(rgba(grp.color.border_rgba(dark)))
                        .shadow(theme.glass_pill_shadow())
                } else {
                    pill.bg(rgba(grp.color.tint_rgba(dark)))
                        .border_b_2()
                        .border_color(rgba(grp.color.border_rgba(dark)))
                        .hover(|s| s.bg(theme.hover_bg))
                };
            } else {
                pill = if is_active {
                    pill.bg(theme.glass_pill_bg())
                        .border_1()
                        .border_color(theme.border_strong)
                        .shadow(theme.glass_pill_shadow())
                } else {
                    pill.hover(|s| s.bg(theme.hover_bg))
                };
            }

            if is_drop_before {
                pill = pill.child(
                    div()
                        .absolute()
                        .left(px(-3.0))
                        .top(px(4.0))
                        .bottom(px(4.0))
                        .w(px(2.5))
                        .rounded_full()
                        .bg(theme.accent),
                );
            }
            if is_drop_after {
                pill = pill.child(
                    div()
                        .absolute()
                        .right(px(-3.0))
                        .top(px(4.0))
                        .bottom(px(4.0))
                        .w(px(2.5))
                        .rounded_full()
                        .bg(theme.accent),
                );
            }
            if is_drop_group {
                pill = pill.child(
                    div()
                        .absolute()
                        .right(px(6.0))
                        .top(px(-8.0))
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded_full()
                        .bg(theme.accent)
                        .text_size(px(8.5))
                        .text_color(theme.accent_ink)
                        .child("Group"),
                );
            }

            if tab.pinned {
                let mono: String = tab
                    .title
                    .chars()
                    .find(|c| c.is_alphanumeric())
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "•".into());
                pill = pill
                    .when_some(effective_color, |el, color| {
                        el.child(
                            div()
                                .size(px(6.0))
                                .rounded_full()
                                .bg(rgb(color.swatch_rgb(dark))),
                        )
                    })
                    .when(effective_color.is_none(), |el| {
                        el.child(icon_element(ICON_PIN, theme.accent, 11.0))
                    })
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(if is_active {
                                theme.text_primary
                            } else {
                                theme.text_secondary
                            })
                            .child(mono),
                    );
            } else {
                pill = pill
                    .when(tab.is_loading, |el| {
                        el.child(div().size(px(5.0)).flex_shrink_0().rounded_full().bg(theme.accent))
                    })
                    .when(!tab.is_loading && tab.color.is_some(), |el| {
                        let c = tab.color.unwrap();
                        el.child(
                            div()
                                .size(px(6.0))
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(rgb(c.swatch_rgb(dark))),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(if is_active {
                                theme.text_primary
                            } else {
                                theme.text_secondary
                            })
                            .child(label),
                    )
                    .when(tab.muted, |el| {
                        el.child(
                            div()
                                .id(("unmute-tab", tab.id.0.as_u128() as usize))
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(18.0))
                                .rounded(theme.radius_pill())
                                .hover(|s| s.bg(theme.hover_bg))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_mute_tab(tab_id, cx);
                                }))
                                .child(icon_element(ICON_VOLUME_OFF, theme.text_muted, 11.0)),
                        )
                    })
                    .child(
                        div()
                            .id(("close-tab", tab.id.0.as_u128() as usize))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(18.0))
                            .rounded(theme.radius_pill())
                            .hover(|s| s.bg(theme.hover_bg))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.close_tab(tab_id, cx);
                            }))
                            .child(icon_element(ICON_CLOSE, theme.text_muted, 10.5)),
                    );
            }

            strip_items.push(pill.into_any_element());
        }

        let linux_csd = cfg!(target_os = "linux")
            && matches!(window.window_decorations(), gpui::Decorations::Client { .. });

        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(40.0))
            .w_full()
            .pl(if cfg!(target_os = "macos") {
                px(80.0) // Reserve space for macOS traffic lights
            } else {
                px(12.0)
            })
            .pr(px(12.0))
            .pt(px(2.0))
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_1()
                    .h_full()
                    .gap(px(4.0))
                    .overflow_hidden()
                    .children(strip_items)
                    .child(icon_btn(
                        "new-tab-btn",
                        ICON_PLUS,
                        theme,
                        cx.listener(|this, _, _, cx| this.open_new_tab("solar://newtab", cx)),
                    ))
                    .when(linux_csd, |el| {
                        el.child(
                            div()
                                .id("linux-window-drag-area")
                                .flex_1()
                                .min_w(px(28.0))
                                .h_full()
                                .on_mouse_down(MouseButton::Left, |ev, window, _| {
                                    if ev.click_count >= 2 {
                                        window.zoom_window();
                                    } else {
                                        window.start_window_move();
                                    }
                                })
                                .on_mouse_down(MouseButton::Right, |ev, window, _| {
                                    window.show_window_menu(ev.position);
                                }),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.0))
                            .px(px(4.0))
                            .py(px(2.0))
                            .rounded(theme.radius_pill())
                            .bg(theme.input_bg)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .when(bg_count > 0, |el| {
                                el.child(icon_btn(
                                    "hibernate-btn",
                                    ICON_HIBERNATE,
                                    theme,
                                    cx.listener(|this, _, _, cx| this.hibernate_tabs(cx)),
                                ))
                            })
                            .when(self.tabs.len() > 1, |el| {
                                el.child(icon_btn(
                                    "detach-tab-btn",
                                    ICON_DETACH,
                                    theme,
                                    cx.listener(|this, _, _, cx| this.detach_active_tab(cx)),
                                ))
                            })
                            .child(icon_btn_tinted(
                                "bookmarks-bar-btn",
                                ICON_BOOKMARKS,
                                if self.bookmarks.bar_visible {
                                    theme.accent
                                } else {
                                    theme.control_tint()
                                },
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    let visible = this.bookmarks.toggle_bar();
                                    this.profile_settings.bookmarks_bar_visible = visible;
                                    this.profile_settings
                                        .save_for_profile(&this.active_profile_id);
                                    cx.notify();
                                }),
                            ))
                            .child(icon_btn_tinted(
                                "passwords-btn",
                                ICON_KEY,
                                if self.passwords_open {
                                    theme.accent
                                } else {
                                    theme.control_tint()
                                },
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.toggle_passwords_panel(cx);
                                }),
                            ))
                            .child(icon_btn_tinted(
                                "downloads-btn",
                                ICON_DOWNLOAD,
                                if self.downloads.active_count() > 0 || self.downloads.panel_open {
                                    theme.accent
                                } else {
                                    theme.control_tint()
                                },
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.downloads.toggle_panel();
                                    if this.downloads.panel_open {
                                        this.profiles_open = false;
                                        this.close_passwords_panel(cx);
                                    } else {
                                        cx.notify();
                                    }
                                }),
                            ))
                            .child(icon_btn(
                                "theme-toggle-btn",
                                if self.theme_mode == ThemeMode::Dark {
                                    ICON_SUN
                                } else {
                                    ICON_MOON
                                },
                                theme,
                                cx.listener(|this, _, _, cx| this.toggle_theme(cx)),
                            )),
                    )
                    .child({
                        let prof = self.active_user_profile();
                        let dark = self.theme_mode == ThemeMode::Dark;
                        let short_name: String = prof.name.chars().take(12).collect();
                        div()
                            .id("profile-switcher-btn")
                            .flex()
                            .flex_row()
                            .flex_shrink_0()
                            .items_center()
                            .h(px(28.0))
                            .pl(px(4.0))
                            .pr(px(9.0))
                            .gap(px(6.0))
                            .rounded(theme.radius_pill())
                            .cursor_pointer()
                            .bg(if self.profiles_open {
                                rgba(prof.color.soft_bg_rgba(dark)).into()
                            } else {
                                theme.input_bg
                            })
                            .border_1()
                            .border_color(if self.profiles_open {
                                rgb(prof.color.swatch_rgb(dark)).into()
                            } else {
                                theme.border_subtle
                            })
                            .hover(|s| s.bg(theme.hover_bg).border_color(theme.border_strong))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_profiles_panel(cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(20.0))
                                    .rounded_full()
                                    .bg(rgb(prof.color.swatch_rgb(dark)))
                                    .text_size(px(9.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(prof.color.ink_rgb(dark)))
                                    .child(prof.monogram()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_primary)
                                    .child(short_name),
                            )
                    })
                    .child(agent_toggle_btn(
                        theme,
                        self.sidebar.open,
                        self.sidebar.running,
                        cx,
                    ))
                    .when(linux_csd, |el| {
                        el.child(render_linux_window_controls(theme, window))
                    }),
            )
    }

    /// Minimalist Liquid Glass toolbar: grouped navigation capsule + centered glass omnibox.
    fn render_toolbar(
        &self,
        theme: SolarTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let connected = self.engine_status.connected;
        let on_start = self.is_on_start_page();
        let omnibox_focused = self.omnibox.read(cx).focus_handle(cx).is_focused(window);
        let active_url = self
            .current_active_tab()
            .map(|t| t.url.clone())
            .unwrap_or_default();
        let active_bookmarked = !on_start && self.bookmarks.is_bookmarked(&active_url);

        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(42.0))
            .w_full()
            .px(px(12.0))
            .pb(px(4.0))
            .gap(px(10.0))
            // Navigation capsule cluster
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(1.0))
                    .px(px(4.0))
                    .py(px(2.0))
                    .rounded(theme.radius_pill())
                    .bg(theme.input_bg)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .child({
                        let (can_back, _) = if self.native_mode {
                            self.active_tab
                                .and_then(|aid| self.tab_nav_caps.get(&aid).copied())
                                .unwrap_or((false, false))
                        } else {
                            (true, true)
                        };
                        icon_btn_tinted(
                            "nav-back",
                            ICON_BACK,
                            if can_back {
                                theme.control_tint()
                            } else {
                                theme.text_muted
                            },
                            theme,
                            cx.listener(|this, _, _, _| this.go_back()),
                        )
                        .into_any_element()
                    })
                    .child({
                        let can_fwd = if self.native_mode {
                            self.active_tab
                                .and_then(|aid| self.tab_nav_caps.get(&aid).copied())
                                .map(|(_, f)| f)
                                .unwrap_or(false)
                        } else {
                            true
                        };
                        icon_btn_tinted(
                            "nav-fwd",
                            ICON_FORWARD,
                            if can_fwd {
                                theme.control_tint()
                            } else {
                                theme.text_muted
                            },
                            theme,
                            cx.listener(|this, _, _, _| this.go_forward()),
                        )
                        .into_any_element()
                    })
                    .child(nav_btn(
                        "nav-reload",
                        ICON_RELOAD,
                        theme,
                        cx.listener(|this, _, _, _| this.reload()),
                    ))
                    .child(nav_btn(
                        "nav-home",
                        ICON_HOME,
                        theme,
                        cx.listener(|this, _, _, cx| this.navigate_to("solar://newtab".into(), cx)),
                    )),
            )
            // Centered Liquid Glass omnibox capsule
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .flex_1()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .flex_1()
                            .max_w(px(620.0))
                            .h(px(32.0))
                            .pl(px(12.0))
                            .pr(px(8.0))
                            .gap(px(8.0))
                            .rounded(theme.radius_pill())
                            .bg(theme.glass_pill_bg())
                            .shadow(theme.glass_pill_shadow())
                            .border_1()
                            .border_color(if omnibox_focused {
                                theme.accent
                            } else {
                                theme.border_strong
                            })
                            .child(if on_start {
                                icon_element(ICON_SEARCH, theme.text_muted, 13.0).into_any_element()
                            } else {
                                icon_element(
                                    ICON_LOCK,
                                    if active_url.starts_with("https://") {
                                        theme.success
                                    } else {
                                        theme.text_muted
                                    },
                                    13.0,
                                )
                                .into_any_element()
                            })
                            .child(div().flex_1().child(self.omnibox.clone()))
                            .when(!on_start && !self.active_saved_accounts.is_empty(), |el| {
                                el.child(
                                    div()
                                        .id("omnibox-touch-id-btn")
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .size(px(22.0))
                                        .rounded(theme.radius_pill())
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.hover_bg))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.trigger_touch_id_autofill(cx);
                                        }))
                                        .child(icon_element(ICON_KEY, theme.accent, 12.5)),
                                )
                            })
                            .when(!on_start, |el| {
                                el.child(
                                    div()
                                        .id("bookmark-star-btn")
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .size(px(22.0))
                                        .rounded(theme.radius_pill())
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.hover_bg))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(tab) = this.current_active_tab().cloned() {
                                                this.bookmarks.toggle(&tab.title, &tab.url);
                                                cx.notify();
                                            }
                                        }))
                                        .child(icon_element(
                                            ICON_STAR,
                                            if active_bookmarked {
                                                theme.accent
                                            } else {
                                                theme.text_muted
                                            },
                                            13.0,
                                        )),
                                )
                            }),
                    ),
            )
            // Quiet right balance slot (shows status pill only when booting or offline)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .min_w(px(116.0))
                    .child(if !connected {
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(theme.radius_pill())
                            .bg(theme.input_bg)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .child(div().size(px(5.0)).rounded_full().bg(
                                if self.engine_status.error.is_some() {
                                    theme.danger
                                } else {
                                    theme.accent
                                },
                            ))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child(if self.engine_status.error.is_some() {
                                        "Offline"
                                    } else {
                                        "Starting…"
                                    }),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .px(px(8.0))
                            .child(div().size(px(5.0)).rounded_full().bg(theme.success))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child("Ready"),
                            )
                            .into_any_element()
                    }),
            )
    }

    fn render_bookmarks_bar(&self, theme: SolarTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let items = self.bookmarks.items().to_vec();
        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(30.0))
            .w_full()
            .px(px(14.0))
            .pb(px(4.0))
            .gap(px(4.0))
            .overflow_hidden()
            .children(items.into_iter().enumerate().map(|(idx, bm)| {
                let url = bm.url.clone();
                div()
                    .id(("bm-bar-item", idx))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .px(px(9.0))
                    .py(px(3.0))
                    .rounded(theme.radius_pill())
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .text_color(theme.text_secondary)
                    .hover(|s| s.bg(theme.hover_bg).text_color(theme.text_primary))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.navigate_to(url.clone(), cx);
                    }))
                    .child(icon_element(ICON_STAR, theme.text_muted, 11.0))
                    .child(bm.title)
            }))
    }

    fn render_tab_context_menu(
        &self,
        theme: SolarTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(menu) = self.tab_context_menu.clone() else {
            return div().into_any_element();
        };
        let dark = self.theme_mode == ThemeMode::Dark;
        let vp = window.viewport_size();
        let vp_w: f32 = vp.width.into();
        let vp_h: f32 = vp.height.into();
        let menu_w = 252.0f32;
        let ax: f32 = menu.anchor.x.into();
        let ay: f32 = menu.anchor.y.into();
        let est_h = match menu.target {
            TabMenuTarget::Tab(_) => 440.0f32,
            TabMenuTarget::Group(_) => 230.0f32,
        };
        let left = ax.clamp(8.0, (vp_w - menu_w - 8.0).max(8.0));
        let top = (ay + 4.0).clamp(40.0, (vp_h - est_h - 8.0).max(40.0));

        let mut card = div()
            .id("tab-context-menu")
            .occlude()
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(menu_w))
            .py(px(6.0))
            .flex()
            .flex_col()
            .rounded(theme.radius_lg())
            .bg(theme.overlay_glass)
            .border_1()
            .border_color(theme.border_strong)
            .shadow(theme.glass_popover_shadow())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

        match menu.target {
            TabMenuTarget::Tab(tab_id) => {
                let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id).cloned() else {
                    return div().into_any_element();
                };
                let can_close_others = !tabs_to_close_others(&self.tabs, tab_id).is_empty();
                let can_close_right = !tabs_to_close_right(&self.tabs, tab_id).is_empty();
                let can_close_left = !tabs_to_close_left(&self.tabs, tab_id).is_empty();
                let can_hibernate = self.native_mode
                    && Some(tab_id) != self.active_tab
                    && self.native_tabs.contains_key(&tab_id);
                let other_groups: Vec<TabGroup> = self
                    .tab_groups
                    .iter()
                    .filter(|g| Some(g.id) != tab.group_id)
                    .cloned()
                    .collect();
                let anchor_pos = menu.anchor;

                card = card
                    .child(tab_menu_item(
                        "tm-new-right",
                        ICON_PLUS,
                        "New Tab to the Right",
                        true,
                        false,
                        theme,
                        cx.listener(move |this, _, _, cx| {
                            this.open_new_tab_next_to(tab_id, true, cx);
                        }),
                    ))
                    .child(tab_menu_sep(theme))
                    .child(tab_menu_item(
                        "tm-new-group",
                        ICON_FOLDER_PLUS,
                        "Add Tab to New Group",
                        true,
                        false,
                        theme,
                        cx.listener(move |this, _, window, cx| {
                            this.create_group_for_tab(tab_id, anchor_pos, window, cx);
                        }),
                    ));

                for (idx, grp) in other_groups.into_iter().enumerate() {
                    let gid = grp.id;
                    let gname = if grp.name.trim().is_empty() {
                        "Unnamed Group".to_owned()
                    } else {
                        grp.name.trim().to_owned()
                    };
                    card = card.child(
                        div()
                            .id(("tm-add-grp", idx))
                            .flex()
                            .flex_row()
                            .items_center()
                            .h(px(28.0))
                            .mx(px(6.0))
                            .px(px(8.0))
                            .gap(px(8.0))
                            .rounded(theme.radius_sm())
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.hover_bg))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.add_tab_to_group(tab_id, gid, cx);
                            }))
                            .child(
                                div()
                                    .size(px(8.0))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    .bg(rgb(grp.color.swatch_rgb(dark))),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_primary)
                                    .child(format!("Add to \"{gname}\"")),
                            ),
                    );
                }

                if let Some(gid) = tab.group_id {
                    card = card
                        .child(tab_menu_item(
                            "tm-edit-grp",
                            ICON_SLIDERS,
                            "Edit Group Name & Color…",
                            true,
                            false,
                            theme,
                            cx.listener(move |this, _, window, cx| {
                                this.open_group_context_menu(gid, anchor_pos, window, cx);
                            }),
                        ))
                        .child(tab_menu_item(
                            "tm-rm-grp",
                            ICON_CLOSE,
                            "Remove from Group",
                            true,
                            false,
                            theme,
                            cx.listener(move |this, _, _, cx| {
                                this.remove_tab_from_group(tab_id, cx);
                            }),
                        ));
                }

                // Inline 9-color Tab Color swatch picker (+ Clear)
                card = card
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .px(px(12.0))
                            .py(px(6.0))
                            .gap(px(5.0))
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(theme.text_muted)
                                    .child("Tab Color"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(5.0))
                                    .children(TabColor::ALL.iter().copied().enumerate().map(
                                        |(idx, color)| {
                                            let selected = tab.color == Some(color);
                                            div()
                                                .id(("tm-color-swatch", idx))
                                                .size(px(16.0))
                                                .rounded_full()
                                                .cursor_pointer()
                                                .bg(rgb(color.swatch_rgb(dark)))
                                                .when(selected, |el| {
                                                    el.border_2().border_color(theme.text_primary)
                                                })
                                                .when(!selected, |el| {
                                                    el.border_1()
                                                        .border_color(theme.border_strong)
                                                        .hover(|s| s.border_color(theme.text_primary))
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.set_tab_color(tab_id, Some(color), cx);
                                                }))
                                        },
                                    ))
                                    .child(
                                        div()
                                            .id("tm-color-clear")
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .size(px(16.0))
                                            .rounded_full()
                                            .cursor_pointer()
                                            .bg(theme.input_bg)
                                            .border_1()
                                            .border_color(if tab.color.is_none() {
                                                theme.text_primary
                                            } else {
                                                theme.border_strong
                                            })
                                            .hover(|s| s.bg(theme.hover_bg))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.set_tab_color(tab_id, None, cx);
                                            }))
                                            .child(icon_element(ICON_CLOSE, theme.text_muted, 8.5)),
                                    ),
                            ),
                    )
                    .child(tab_menu_sep(theme))
                    .child(tab_menu_item(
                        "tm-reload",
                        ICON_RELOAD,
                        "Reload",
                        true,
                        false,
                        theme,
                        cx.listener(move |this, _, _, cx| {
                            this.reload_tab(tab_id, cx);
                        }),
                    ))
                    .child(tab_menu_item(
                        "tm-dup",
                        ICON_COPY,
                        "Duplicate",
                        true,
                        false,
                        theme,
                        cx.listener(move |this, _, _, cx| {
                            this.duplicate_tab(tab_id, cx);
                        }),
                    ))
                    .child(tab_menu_item(
                        "tm-pin",
                        ICON_PIN,
                        if tab.pinned { "Unpin Tab" } else { "Pin Tab" },
                        true,
                        false,
                        theme,
                        cx.listener(move |this, _, _, cx| {
                            this.toggle_pin_tab(tab_id, cx);
                        }),
                    ))
                    .child(tab_menu_item(
                        "tm-mute",
                        if tab.muted { ICON_VOLUME } else { ICON_VOLUME_OFF },
                        if tab.muted { "Unmute Tab" } else { "Mute Tab" },
                        true,
                        false,
                        theme,
                        cx.listener(move |this, _, _, cx| {
                            this.toggle_mute_tab(tab_id, cx);
                        }),
                    ))
                    .when(can_hibernate, |el| {
                        el.child(tab_menu_item(
                            "tm-hibernate",
                            ICON_HIBERNATE,
                            "Hibernate Tab",
                            true,
                            false,
                            theme,
                            cx.listener(move |this, _, _, cx| {
                                this.hibernate_single_tab(tab_id, cx);
                            }),
                        ))
                    })
                    .child(tab_menu_item(
                        "tm-detach",
                        ICON_DETACH,
                        "Move Tab to New Window",
                        true,
                        false,
                        theme,
                        cx.listener(move |this, _, _, cx| {
                            this.detach_tab(tab_id, cx);
                        }),
                    ))
                    .child(tab_menu_sep(theme))
                    .child(tab_menu_item(
                        "tm-close",
                        ICON_CLOSE,
                        "Close",
                        true,
                        false,
                        theme,
                        cx.listener(move |this, _, _, cx| {
                            this.tab_context_menu = None;
                            this.close_tab(tab_id, cx);
                        }),
                    ))
                    .child(tab_menu_item(
                        "tm-close-others",
                        ICON_CLOSE,
                        "Close Other Tabs",
                        can_close_others,
                        false,
                        theme,
                        cx.listener(move |this, _, _, cx| {
                            if can_close_others {
                                this.close_other_tabs(tab_id, cx);
                            }
                        }),
                    ))
                    .child(tab_menu_item(
                        "tm-close-right",
                        ICON_CLOSE,
                        "Close Tabs to the Right",
                        can_close_right,
                        false,
                        theme,
                        cx.listener(move |this, _, _, cx| {
                            if can_close_right {
                                this.close_tabs_to_right(tab_id, cx);
                            }
                        }),
                    ))
                    .child(tab_menu_item(
                        "tm-close-left",
                        ICON_CLOSE,
                        "Close Tabs to the Left",
                        can_close_left,
                        false,
                        theme,
                        cx.listener(move |this, _, _, cx| {
                            if can_close_left {
                                this.close_tabs_to_left(tab_id, cx);
                            }
                        }),
                    ));
            }
            TabMenuTarget::Group(group_id) => {
                let Some(grp) = self.tab_groups.iter().find(|g| g.id == group_id).cloned() else {
                    return div().into_any_element();
                };
                card = card
                    .child(
                        div()
                            .px(px(10.0))
                            .pt(px(4.0))
                            .pb(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .h(px(30.0))
                                    .px(px(9.0))
                                    .gap(px(6.0))
                                    .rounded(theme.radius_sm())
                                    .bg(theme.input_bg)
                                    .border_1()
                                    .border_color(rgba(grp.color.border_rgba(dark)))
                                    .child(
                                        div()
                                            .size(px(8.0))
                                            .flex_shrink_0()
                                            .rounded_full()
                                            .bg(rgb(grp.color.swatch_rgb(dark))),
                                    )
                                    .child(div().flex_1().child(self.group_name_input.clone())),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .px(px(12.0))
                            .py(px(6.0))
                            .children(TabColor::ALL.iter().copied().enumerate().map(|(idx, color)| {
                                let selected = grp.color == color;
                                div()
                                    .id(("gm-color-swatch", idx))
                                    .size(px(18.0))
                                    .rounded_full()
                                    .cursor_pointer()
                                    .bg(rgb(color.swatch_rgb(dark)))
                                    .when(selected, |el| {
                                        el.border_2().border_color(theme.text_primary)
                                    })
                                    .when(!selected, |el| {
                                        el.border_1()
                                            .border_color(theme.border_strong)
                                            .hover(|s| s.border_color(theme.text_primary))
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_group_color(group_id, color, cx);
                                    }))
                            })),
                    )
                    .child(tab_menu_sep(theme))
                    .child(tab_menu_item(
                        "gm-new-tab",
                        ICON_PLUS,
                        "New Tab in Group",
                        true,
                        false,
                        theme,
                        cx.listener(move |this, _, _, cx| {
                            this.open_new_tab_in_group(group_id, cx);
                        }),
                    ))
                    .child(tab_menu_item(
                        "gm-ungroup",
                        ICON_REUSE,
                        "Ungroup",
                        true,
                        false,
                        theme,
                        cx.listener(move |this, _, _, cx| {
                            this.ungroup(group_id, cx);
                        }),
                    ))
                    .child(tab_menu_item(
                        "gm-detach",
                        ICON_DETACH,
                        "Move Group to New Window",
                        true,
                        false,
                        theme,
                        cx.listener(move |this, _, _, cx| {
                            this.detach_group(group_id, cx);
                        }),
                    ))
                    .child(tab_menu_item(
                        "gm-close",
                        ICON_CLOSE,
                        "Close Group",
                        true,
                        true,
                        theme,
                        cx.listener(move |this, _, _, cx| {
                            this.close_group(group_id, cx);
                        }),
                    ));
            }
        }

        div()
            .id("tab-menu-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.tab_context_menu = None;
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    this.tab_context_menu = None;
                    cx.notify();
                }),
            )
            .child(card)
            .into_any_element()
    }

    fn current_layout_bounds(&self, window: &Window) -> (f32, f32, f32, f32, f32) {
        let wb = window.bounds();
        let win_w: f32 = wb.size.width.into();
        let win_h: f32 = wb.size.height.into();
        let (vp_w, vp_h, vp_top) = self
            .viewport_bounds
            .lock()
            .ok()
            .and_then(|g| *g)
            .map(|b| {
                let w: f32 = b.size.width.into();
                let h: f32 = b.size.height.into();
                let y: f32 = b.origin.y.into();
                (w.max(240.0), h.max(180.0), y)
            })
            .unwrap_or_else(|| {
                let est_vp_w = if self.sidebar.open && !self.page_fullscreen {
                    (win_w - self.pane_layout.agent_sidebar_width - 26.0).max(240.0)
                } else {
                    (win_w - 16.0).max(240.0)
                };
                (est_vp_w, (win_h - 100.0).max(180.0), 82.0)
            });
        (win_w.max(580.0), win_h.max(320.0), vp_w, vp_h, vp_top)
    }

    fn begin_pane_resize(
        &mut self,
        kind: PaneResizeKind,
        mouse_pos: Point<Pixels>,
        window: &Window,
    ) {
        let (win_w, win_h, vp_w, vp_h, vp_top) = self.current_layout_bounds(window);
        let mouse_y: f32 = mouse_pos.y.into();
        let start_width = match kind {
            PaneResizeKind::AgentSidebarWidth => {
                self.pane_layout.effective_agent_sidebar_width(win_w)
            }
            PaneResizeKind::PasswordsWidth | PaneResizeKind::PasswordsCorner => {
                self.pane_layout.effective_passwords_width(vp_w)
            }
            PaneResizeKind::DownloadsWidth | PaneResizeKind::DownloadsCorner => {
                self.pane_layout.effective_downloads_width(vp_w)
            }
            PaneResizeKind::FindBarWidth => self.pane_layout.effective_find_bar_width(vp_w),
            PaneResizeKind::PermissionWidth => self.pane_layout.effective_permission_width(vp_w),
            PaneResizeKind::LoginBannerWidth => self.pane_layout.effective_login_banner_width(vp_w),
            PaneResizeKind::ProfilesWidth | PaneResizeKind::ProfilesCorner => {
                self.pane_layout.effective_profiles_width(vp_w)
            }
            PaneResizeKind::AgentComposerHeight
            | PaneResizeKind::ModelDropdownHeight
            | PaneResizeKind::PasswordsHeight
            | PaneResizeKind::DownloadsHeight
            | PaneResizeKind::ProfilesHeight => 0.0,
        };
        let start_height = match kind {
            PaneResizeKind::AgentComposerHeight => {
                self.pane_layout.effective_agent_composer_height(win_h)
            }
            PaneResizeKind::ModelDropdownHeight => self.pane_layout.model_dropdown_height,
            PaneResizeKind::PasswordsHeight | PaneResizeKind::PasswordsCorner => {
                let max_h = (vp_h - 28.0).clamp(240.0, 860.0);
                if self.pane_layout.passwords_height_pinned {
                    self.pane_layout.passwords_height.clamp(240.0, max_h)
                } else {
                    (mouse_y - vp_top - 14.0).clamp(240.0, max_h)
                }
            }
            PaneResizeKind::DownloadsHeight | PaneResizeKind::DownloadsCorner => {
                let max_h = (vp_h - 28.0).clamp(180.0, 820.0);
                if self.pane_layout.downloads_height_pinned {
                    self.pane_layout.downloads_height.clamp(180.0, max_h)
                } else {
                    (mouse_y - vp_top - 14.0).clamp(180.0, max_h)
                }
            }
            PaneResizeKind::ProfilesHeight | PaneResizeKind::ProfilesCorner => {
                let max_h = (vp_h - 28.0).clamp(280.0, 880.0);
                if self.pane_layout.profiles_height_pinned {
                    self.pane_layout.profiles_height.clamp(280.0, max_h)
                } else {
                    (mouse_y - vp_top - 14.0).clamp(280.0, max_h)
                }
            }
            PaneResizeKind::AgentSidebarWidth
            | PaneResizeKind::PasswordsWidth
            | PaneResizeKind::DownloadsWidth
            | PaneResizeKind::FindBarWidth
            | PaneResizeKind::PermissionWidth
            | PaneResizeKind::LoginBannerWidth
            | PaneResizeKind::ProfilesWidth => 0.0,
        };
        self.pane_resize_anchor = Some(PaneResizeAnchor {
            kind,
            start_mouse: mouse_pos,
            start_width,
            start_height,
        });
        self.pane_resize_dragging = false;
    }

    fn on_pane_resize_drag_move(
        &mut self,
        ev: &DragMoveEvent<PaneResizeDrag>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kind = ev.drag(cx).0;
        let (win_w, win_h, vp_w, vp_h, _vp_top) = self.current_layout_bounds(window);
        let anchor = match self.pane_resize_anchor {
            Some(a) if a.kind == kind => a,
            _ => {
                self.begin_pane_resize(kind, ev.event.position, window);
                match self.pane_resize_anchor {
                    Some(a) => a,
                    None => return,
                }
            }
        };
        let was_dragging = self.pane_resize_dragging;
        self.pane_resize_dragging = true;
        if self
            .pane_layout
            .apply_drag(anchor, ev.event.position, win_w, win_h, vp_w, vp_h)
            || !was_dragging
        {
            cx.notify();
        }
    }

    fn pane_resize_handle(
        &self,
        id: &'static str,
        kind: PaneResizeKind,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .cursor(kind.cursor_style())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    if ev.click_count >= 2 {
                        this.pane_layout.reset(kind);
                        this.pane_resize_anchor = None;
                        this.pane_resize_dragging = false;
                        this.persist_session();
                        cx.stop_propagation();
                        cx.notify();
                    } else {
                        this.begin_pane_resize(kind, ev.position, window);
                    }
                }),
            )
            .on_drag(PaneResizeDrag(kind), |_, _, _, cx| {
                cx.new(|_| EmptyResizeGhost)
            })
    }

    fn render_agent_sidebar_splitter(
        &self,
        theme: SolarTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self.pane_resize_dragging
            && self
                .pane_resize_anchor
                .is_some_and(|a| a.kind == PaneResizeKind::AgentSidebarWidth);
        self.pane_resize_handle(
            "agent-sidebar-splitter",
            PaneResizeKind::AgentSidebarWidth,
            cx,
        )
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .w(px(10.0))
        .h_full()
        .group("sidebar-split-grp")
        .child(
            div()
                .w(px(3.0))
                .h(px(44.0))
                .rounded_full()
                .bg(if active {
                    theme.accent
                } else {
                    gpui::transparent_black()
                })
                .group_hover("sidebar-split-grp", |s| s.bg(theme.border_strong)),
        )
    }

    fn render_find_bar(
        &self,
        theme: SolarTheme,
        vp_w: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let status = self.find_bar.status_label();
        let eff_w = self.pane_layout.effective_find_bar_width(vp_w);
        div()
            .id("find-bar-overlay")
            .occlude()
            .absolute()
            .top(px(14.0))
            .right(px(16.0))
            .flex()
            .flex_row()
            .items_center()
            .w(px(eff_w))
            .h(px(38.0))
            .px(px(12.0))
            .gap(px(6.0))
            .rounded(theme.radius_pill())
            .bg(theme.overlay_glass)
            .border_1()
            .border_color(theme.border_strong)
            .shadow(theme.glass_popover_shadow())
            .child(
                self.pane_resize_handle("find-bar-resize-left", PaneResizeKind::FindBarWidth, cx)
                    .absolute()
                    .left(px(0.0))
                    .top(px(4.0))
                    .bottom(px(4.0))
                    .w(px(8.0)),
            )
            .child(icon_element(ICON_SEARCH, theme.text_muted, 13.0))
            .child(div().flex_1().child(self.find_input.clone()))
            .when(!status.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(if self.find_bar.found {
                            theme.text_secondary
                        } else {
                            theme.danger
                        })
                        .child(status),
                )
            })
            .child(icon_btn(
                "find-prev-btn",
                ICON_CHEVRON_UP,
                theme,
                cx.listener(|this, _, _, cx| this.run_find_in_page(true, cx)),
            ))
            .child(icon_btn(
                "find-next-btn",
                ICON_CHEVRON_DOWN,
                theme,
                cx.listener(|this, _, _, cx| this.run_find_in_page(false, cx)),
            ))
            .child(icon_btn(
                "find-close-btn",
                ICON_CLOSE,
                theme,
                cx.listener(|this, _, _, cx| this.close_find_bar(cx)),
            ))
    }

    fn render_passwords_popover(
        &self,
        theme: SolarTheme,
        vp_w: f32,
        vp_h: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let host = self.active_http_host();
        let touch_id = self.passwords_touch_id;
        let busy = self.passwords_busy;
        let status = self.passwords_status.clone();
        let matches = self.passwords_matches.clone();
        let managers = self.passwords_managers.clone();
        let eff_w = self.pane_layout.effective_passwords_width(vp_w);
        let eff_h = self.pane_layout.effective_passwords_height(vp_h);

        let outer = div()
            .id("passwords-popover")
            .occlude()
            .absolute()
            .top(px(14.0))
            .right(px(16.0))
            .flex()
            .flex_col()
            .w(px(eff_w))
            .overflow_hidden()
            .rounded(theme.radius_xl())
            .bg(theme.overlay_glass)
            .border_1()
            .border_color(theme.border_strong)
            .shadow(theme.glass_popover_shadow());
        let outer = if self.pane_layout.passwords_height_pinned {
            outer.h(px(eff_h))
        } else {
            outer.max_h(px(eff_h))
        };

        outer
            // Header (pinned)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .px(px(14.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(7.0))
                            .child(icon_element(ICON_KEY, theme.accent, 14.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme.text_primary)
                                    .child("Passwords & Touch ID"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .px(px(7.0))
                                    .py(px(2.5))
                                    .rounded(theme.radius_pill())
                                    .bg(theme.input_bg)
                                    .border_1()
                                    .border_color(theme.border_subtle)
                                    .child(div().size(px(5.0)).rounded_full().bg(
                                        if touch_id.biometrics {
                                            theme.success
                                        } else if touch_id.device_owner {
                                            theme.accent
                                        } else {
                                            theme.danger
                                        },
                                    ))
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .text_color(theme.text_secondary)
                                            .child(touch_id.label()),
                                    ),
                            )
                            .child(icon_btn(
                                "close-passwords-btn",
                                ICON_CLOSE,
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.close_passwords_panel(cx);
                                }),
                            )),
                    ),
            )
            // Body (scrollable)
            .child(
                div()
                    .id("passwords-popover-body")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(12.0))
                    .gap(px(10.0))
                    // Active site + Touch ID autofill CTA
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .p(px(10.0))
                            .rounded(theme.radius_md())
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(theme.text_muted)
                                            .child("Active Site"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(theme.text_primary)
                                            .child(
                                                host.clone()
                                                    .unwrap_or_else(|| "Internal page".to_owned()),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .id("touch-id-autofill-btn")
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(6.0))
                                    .h(px(30.0))
                                    .rounded(theme.radius_pill())
                                    .cursor_pointer()
                                    .bg(if busy {
                                        theme.input_bg
                                    } else {
                                        theme.accent
                                    })
                                    .text_size(px(11.5))
                                    .text_color(if busy {
                                        theme.text_muted
                                    } else {
                                        theme.accent_ink
                                    })
                                    .hover(|s| {
                                        if busy {
                                            s
                                        } else {
                                            s.opacity(0.92)
                                        }
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.trigger_touch_id_autofill(cx);
                                    }))
                                    .child(icon_element(
                                        ICON_LOCK,
                                        if busy {
                                            theme.text_muted
                                        } else {
                                            theme.accent_ink
                                        },
                                        12.0,
                                    ))
                                    .child(if busy {
                                        "Authenticating…"
                                    } else if cfg!(target_os = "macos") {
                                        "Unlock & Autofill with Touch ID (⌘\\)"
                                    } else {
                                        "Unlock & Autofill Saved Login (Ctrl+\\)"
                                    }),
                            ),
                    )
                    // Efficiency controls: auto-prompt toggle & warm Touch ID session lock
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(theme.radius_md())
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(theme.text_primary)
                                            .child("Auto-prompt Touch ID on login fields"),
                                    )
                                    .when(
                                        self.unlocked_autofill_cache
                                            .as_ref()
                                            .is_some_and(|(_, _, at)| {
                                                at.elapsed() < Duration::from_secs(120)
                                            }),
                                        |el| {
                                            el.child(
                                                div()
                                                    .text_size(px(9.5))
                                                    .text_color(theme.success)
                                                    .child("Touch ID session active (instant fill)"),
                                            )
                                        },
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(5.0))
                                    .when(
                                        self.unlocked_autofill_cache
                                            .as_ref()
                                            .is_some_and(|(_, _, at)| {
                                                at.elapsed() < Duration::from_secs(120)
                                            }),
                                        |el| {
                                            el.child(
                                                div()
                                                    .id("lock-touch-id-session-btn")
                                                    .px(px(7.0))
                                                    .py(px(2.5))
                                                    .rounded(theme.radius_pill())
                                                    .bg(theme.input_bg)
                                                    .border_1()
                                                    .border_color(theme.border_subtle)
                                                    .cursor_pointer()
                                                    .text_size(px(9.5))
                                                    .text_color(theme.text_secondary)
                                                    .hover(|s| s.bg(theme.hover_bg))
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.unlocked_autofill_cache = None;
                                                        this.passwords_matches.clear();
                                                        this.passwords_status = Some((
                                                            "Touch ID session locked.".to_owned(),
                                                            false,
                                                        ));
                                                        cx.notify();
                                                    }))
                                                    .child("Lock"),
                                            )
                                        },
                                    )
                                    .child(
                                        div()
                                            .id("toggle-touch-id-auto-btn")
                                            .px(px(8.0))
                                            .py(px(2.5))
                                            .rounded(theme.radius_pill())
                                            .bg(if self.touch_id_auto_prompt {
                                                theme.accent_soft
                                            } else {
                                                theme.input_bg
                                            })
                                            .border_1()
                                            .border_color(if self.touch_id_auto_prompt {
                                                theme.accent
                                            } else {
                                                theme.border_subtle
                                            })
                                            .cursor_pointer()
                                            .text_size(px(9.5))
                                            .text_color(if self.touch_id_auto_prompt {
                                                theme.accent_text
                                            } else {
                                                theme.text_muted
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.touch_id_auto_prompt =
                                                    !this.touch_id_auto_prompt;
                                                cx.notify();
                                            }))
                                            .child(if self.touch_id_auto_prompt {
                                                "On"
                                            } else {
                                                "Off"
                                            }),
                                    ),
                            ),
                    )
                    // Status feedback banner
                    .when_some(status, |el, (msg, is_error)| {
                        el.child(
                            div()
                                .px(px(10.0))
                                .py(px(7.0))
                                .rounded(theme.radius_md())
                                .bg(if is_error {
                                    theme.danger_soft
                                } else {
                                    theme.input_bg
                                })
                                .border_1()
                                .border_color(if is_error {
                                    theme.danger
                                } else {
                                    theme.border_subtle
                                })
                                .text_size(px(11.0))
                                .text_color(if is_error {
                                    theme.danger
                                } else {
                                    theme.text_secondary
                                })
                                .child(msg),
                        )
                    })
                    // Unlocked matches list
                    .when(!matches.is_empty(), |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(theme.text_muted)
                                        .child("Unlocked Matches (click to fill)"),
                                )
                                .children(matches.into_iter().enumerate().map(|(idx, cred)| {
                                    let uname = if cred.username.is_empty() {
                                        "(no username)".to_owned()
                                    } else {
                                        cred.username
                                    };
                                    div()
                                        .id(("pw-match-row", idx))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .px(px(9.0))
                                        .py(px(6.0))
                                        .rounded(theme.radius_sm())
                                        .bg(theme.input_bg)
                                        .border_1()
                                        .border_color(theme.border_subtle)
                                        .cursor_pointer()
                                        .hover(|s| {
                                            s.bg(theme.hover_bg).border_color(theme.accent)
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.fill_unlocked_credential(idx, cx);
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .child(
                                                    div()
                                                        .text_size(px(11.5))
                                                        .text_color(theme.text_primary)
                                                        .child(uname),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(10.0))
                                                        .text_color(theme.text_muted)
                                                        .child(format!(
                                                            "{} · {}",
                                                            cred.host,
                                                            cred.manager.label()
                                                        )),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(10.5))
                                                .text_color(theme.accent)
                                                .child("Fill"),
                                        )
                                })),
                        )
                    })
                    // Save Login to Keychain form
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .p(px(10.0))
                            .rounded(theme.radius_md())
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(theme.text_muted)
                                    .child(if cfg!(target_os = "macos") {
                                        "Save Login to macOS Keychain"
                                    } else if cfg!(target_os = "windows") {
                                        "Save Login to Windows Credential Manager"
                                    } else {
                                        "Save Login to Linux Secret Service"
                                    }),
                            )
                            .child(
                                div()
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .rounded(theme.radius_sm())
                                    .bg(theme.input_bg)
                                    .border_1()
                                    .border_color(theme.border_subtle)
                                    .child(self.password_user_input.clone()),
                            )
                            .child(
                                div()
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .rounded(theme.radius_sm())
                                    .bg(theme.input_bg)
                                    .border_1()
                                    .border_color(theme.border_subtle)
                                    .child(self.password_secret_input.clone()),
                            )
                            .child(
                                div()
                                    .id("save-keychain-btn")
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_center()
                                    .h(px(26.0))
                                    .rounded(theme.radius_pill())
                                    .bg(theme.input_bg)
                                    .border_1()
                                    .border_color(theme.border_strong)
                                    .cursor_pointer()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_primary)
                                    .hover(|s| s.bg(theme.hover_bg))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.trigger_save_keychain_credential(cx);
                                    }))
                                    .child(if cfg!(target_os = "macos") {
                                        "Save with Touch ID"
                                    } else {
                                        "Save Login"
                                    }),
                            ),
                    )
                    // Connected Managers
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(theme.text_muted)
                                    .child("Connected Password Managers"),
                            )
                            .children(
                                managers
                                    .into_iter()
                                    .filter(|m| {
                                        m.available
                                            || m.kind == PasswordManagerKind::OnePasswordCli
                                    })
                                    .enumerate()
                                    .map(|(idx, mgr)| {
                                        let is_1p = mgr.kind == PasswordManagerKind::OnePasswordCli;
                                        let op_app_installed = is_onepassword_app_installed();
                                        let dot_color = if mgr.available {
                                            theme.success
                                        } else {
                                            theme.text_muted
                                        };
                                        div()
                                            .id(("pw-mgr-row", idx))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.0))
                                            .px(px(9.0))
                                            .py(px(6.0))
                                            .rounded(theme.radius_sm())
                                            .bg(theme.card_bg)
                                            .border_1()
                                            .border_color(theme.border_subtle)
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_row()
                                                            .items_center()
                                                            .gap(px(5.0))
                                                            .child(
                                                                div()
                                                                    .size(px(5.0))
                                                                    .rounded_full()
                                                                    .bg(dot_color),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.0))
                                                                    .text_color(theme.text_primary)
                                                                    .child(mgr.kind.label()),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(9.5))
                                                            .text_color(theme.text_muted)
                                                            .child(mgr.detail),
                                                    ),
                                            )
                                            .when(is_1p, |el| {
                                                el.child(
                                                    div()
                                                        .id("open-onepassword-btn")
                                                        .px(px(8.0))
                                                        .py(px(3.0))
                                                        .rounded(theme.radius_pill())
                                                        .bg(theme.input_bg)
                                                        .border_1()
                                                        .border_color(theme.border_strong)
                                                        .cursor_pointer()
                                                        .text_size(px(10.0))
                                                        .text_color(theme.text_primary)
                                                        .hover(|s| s.bg(theme.hover_bg))
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                if op_app_installed {
                                                                    match open_onepassword_app() {
                                                                        Ok(()) => {
                                                                            this.passwords_status =
                                                                                Some((
                                                                                    "Opened 1Password."
                                                                                        .to_owned(),
                                                                                    false,
                                                                                ));
                                                                        }
                                                                        Err(e) => {
                                                                            this.passwords_status =
                                                                                Some((e, true));
                                                                        }
                                                                    }
                                                                } else {
                                                                    this.open_new_tab(
                                                                        "https://1password.com/downloads/mac",
                                                                        cx,
                                                                    );
                                                                    this.close_passwords_panel(cx);
                                                                }
                                                                cx.notify();
                                                            },
                                                        ))
                                                        .child(if op_app_installed {
                                                            "Open"
                                                        } else {
                                                            "Get"
                                                        }),
                                                )
                                            })
                                    }),
                            ),
                    ),
            )
            .child(
                self.pane_resize_handle(
                    "passwords-resize-left",
                    PaneResizeKind::PasswordsWidth,
                    cx,
                )
                .absolute()
                .left(px(0.0))
                .top(px(12.0))
                .bottom(px(14.0))
                .w(px(8.0)),
            )
            .child(
                self.pane_resize_handle(
                    "passwords-resize-bottom",
                    PaneResizeKind::PasswordsHeight,
                    cx,
                )
                .absolute()
                .left(px(14.0))
                .right(px(12.0))
                .bottom(px(0.0))
                .h(px(8.0)),
            )
            .child(
                self.pane_resize_handle(
                    "passwords-resize-corner",
                    PaneResizeKind::PasswordsCorner,
                    cx,
                )
                .absolute()
                .left(px(0.0))
                .bottom(px(0.0))
                .size(px(14.0))
                .flex()
                .items_end()
                .justify_start()
                .p(px(3.0))
                .child(div().size(px(5.0)).rounded_full().bg(theme.border_strong)),
            )
    }

    fn render_inline_autofill_menu(
        &self,
        theme: SolarTheme,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let state = self.inline_autofill.clone()?;
        let (vp_w, vp_h) = self
            .viewport_bounds
            .lock()
            .ok()
            .and_then(|g| *g)
            .map(|b| {
                let w: f32 = b.size.width.into();
                let h: f32 = b.size.height.into();
                (w.max(360.0), h.max(240.0))
            })
            .unwrap_or((1000.0, 760.0));
        let menu_w = 276.0_f32;
        let left = state.rect.x.clamp(8.0, (vp_w - menu_w - 8.0).max(8.0));
        let below = state.rect.y + state.rect.height + 6.0;
        let top = if below + 150.0 > vp_h {
            (state.rect.y - 116.0).max(8.0)
        } else {
            below.max(8.0)
        };

        let op_cli = is_onepassword_cli_installed();
        let op_app = is_onepassword_app_installed();
        let warm_touch_id = self
            .unlocked_autofill_cache
            .as_ref()
            .is_some_and(|(ch, cred, at)| {
                at.elapsed() < Duration::from_secs(120)
                    && (ch == &state.host || cred.host == state.host)
            });
        let has_cached_otp = self
            .cached_otp
            .as_ref()
            .is_some_and(|(ch, _, at)| {
                at.elapsed() < Duration::from_secs(120)
                    && host_candidates_for_url(&state.url)
                        .iter()
                        .any(|c| c == ch)
            });
        let show_suggest_password = state.field_kind == LoginFieldKind::NewPassword
            || (state.field_kind == LoginFieldKind::Password && state.saved_accounts.is_empty());
        let url_op = state.url.clone();
        let host_op = state.host.clone();
        let url_otp = state.url.clone();
        let host_otp = state.host.clone();
        let host_gen = state.host.clone();

        Some(
            div()
                .id("inline-autofill-menu")
                .occlude()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(menu_w))
                .p(px(5.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .rounded(theme.radius_lg())
                .bg(gpui::Hsla {
                    a: 1.0,
                    ..theme.overlay_glass
                })
                .border_1()
                .border_color(theme.border_strong)
                .shadow(theme.glass_popover_shadow())
                .children(state.saved_accounts.iter().take(3).enumerate().map(
                    |(idx, acct)| {
                        let user_lbl = if acct.username.trim().is_empty() {
                            state.host.clone()
                        } else {
                            acct.username.clone()
                        };
                        div()
                            .id(("inline-af-acct", idx))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .px(px(9.0))
                            .py(px(7.0))
                            .rounded(theme.radius_sm())
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.hover_bg))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.trigger_touch_id_autofill(cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .min_w_0()
                                    .gap(px(7.0))
                                    .child(icon_element(ICON_KEY, theme.accent, 12.5))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(theme.text_primary)
                                                    .truncate()
                                                    .child(user_lbl),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(9.5))
                                                    .text_color(theme.text_muted)
                                                    .child(acct.manager.label()),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(9.5))
                                    .text_color(if warm_touch_id {
                                        theme.success
                                    } else {
                                        theme.text_muted
                                    })
                                    .child(if warm_touch_id { "Instant" } else { "Touch ID" }),
                            )
                    },
                ))
                .when(
                    state.field_kind == LoginFieldKind::Otp && (has_cached_otp || op_cli),
                    |el| {
                        el.child(
                            div()
                                .id("inline-af-otp")
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .px(px(9.0))
                                .py(px(7.0))
                                .rounded(theme.radius_sm())
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.hover_bg))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.trigger_otp_autofill(
                                        url_otp.clone(),
                                        host_otp.clone(),
                                        cx,
                                    );
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(7.0))
                                        .child(icon_element(ICON_LOCK, theme.accent, 12.0))
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(theme.text_primary)
                                                .child("Fill 2FA Code · 1Password"),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(9.5))
                                        .text_color(theme.text_muted)
                                        .child("Touch ID"),
                                ),
                        )
                    },
                )
                .when(op_cli && state.field_kind != LoginFieldKind::Otp, |el| {
                    el.child(
                        div()
                            .id("inline-af-1p-fill")
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .px(px(9.0))
                            .py(px(7.0))
                            .rounded(theme.radius_sm())
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.hover_bg))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.trigger_onepassword_autofill(
                                    url_op.clone(),
                                    host_op.clone(),
                                    cx,
                                );
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(7.0))
                                    .child(icon_element(ICON_KEY, theme.accent, 12.5))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_primary)
                                            .child("Fill with 1Password"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(9.5))
                                    .text_color(theme.text_muted)
                                    .child("Touch ID"),
                            ),
                    )
                })
                .when(!op_cli && op_app && state.field_kind != LoginFieldKind::Otp, |el| {
                    el.child(
                        div()
                            .id("inline-af-1p-open")
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .px(px(9.0))
                            .py(px(7.0))
                            .rounded(theme.radius_sm())
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.hover_bg))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let _ = open_onepassword_app();
                                this.inline_autofill = None;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(7.0))
                                    .child(icon_element(ICON_KEY, theme.accent, 12.5))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_primary)
                                            .child("Open 1Password"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(9.5))
                                    .text_color(theme.text_muted)
                                    .child("App"),
                            ),
                    )
                })
                .when(
                    state.saved_accounts.is_empty()
                        && !op_cli
                        && state.field_kind != LoginFieldKind::Otp,
                    |el| {
                        el.child(
                            div()
                                .id("inline-af-touch-id")
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .px(px(9.0))
                                .py(px(7.0))
                                .rounded(theme.radius_sm())
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.hover_bg))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.trigger_touch_id_autofill(cx);
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(7.0))
                                        .child(icon_element(ICON_LOCK, theme.accent, 12.0))
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(theme.text_primary)
                                                .child("Fill with Touch ID"),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(9.5))
                                        .text_color(theme.text_muted)
                                        .child("⌘\\"),
                                ),
                        )
                    },
                )
                .when(show_suggest_password, |el| {
                    el.child(
                        div()
                            .id("inline-af-suggest-pw")
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .px(px(9.0))
                            .py(px(7.0))
                            .rounded(theme.radius_sm())
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.hover_bg))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.trigger_suggest_strong_password(host_gen.clone(), cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(7.0))
                                    .child(icon_element(ICON_AGENT, theme.accent, 12.0))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_primary)
                                            .child("Suggest Strong Password"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(9.5))
                                    .text_color(theme.text_muted)
                                    .child("19-char"),
                            ),
                    )
                })
                .into_any_element(),
        )
    }

    fn render_login_banners(
        &self,
        theme: SolarTheme,
        vp_w: f32,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let banner_w = self.pane_layout.effective_login_banner_width(vp_w);
        if let Some(pending) = self.save_login_banner.clone() {
            let user_display = if pending.username.trim().is_empty() {
                "Account".to_owned()
            } else {
                pending.username.clone()
            };
            let busy = self.passwords_busy;
            let has_1p_cli = is_onepassword_cli_installed();
            return Some(
                div()
                    .id("save-login-banner")
                    .occlude()
                    .absolute()
                    .top(px(14.0))
                    .right(px(16.0))
                    .flex()
                    .flex_col()
                    .w(px(banner_w))
                    .p(px(12.0))
                    .gap(px(8.0))
                    .rounded(theme.radius_xl())
                    .bg(gpui::Hsla {
                    a: 1.0,
                    ..theme.overlay_glass
                })
                    .border_1()
                    .border_color(theme.border_strong)
                    .shadow(theme.glass_popover_shadow())
                    .child(
                        self.pane_resize_handle(
                            "save-login-resize-left",
                            PaneResizeKind::LoginBannerWidth,
                            cx,
                        )
                        .absolute()
                        .left(px(0.0))
                        .top(px(8.0))
                        .bottom(px(8.0))
                        .w(px(8.0)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(icon_element(ICON_KEY, theme.accent, 13.5))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text_primary)
                                            .child(format!("Save login for {}?", pending.host)),
                                    ),
                            )
                            .child(icon_btn(
                                "dismiss-save-login-btn",
                                ICON_CLOSE,
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.save_login_banner = None;
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.text_secondary)
                            .child(format!("{user_display} · ••••••••")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("not-now-save-login-btn")
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(theme.radius_pill())
                                    .bg(theme.input_bg)
                                    .border_1()
                                    .border_color(theme.border_subtle)
                                    .cursor_pointer()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_secondary)
                                    .hover(|s| s.bg(theme.hover_bg))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.save_login_banner = None;
                                        cx.notify();
                                    }))
                                    .child("Not now"),
                            )
                            .when(has_1p_cli, |el| {
                                el.child(
                                    div()
                                        .id("save-keychain-secondary-btn")
                                        .px(px(10.0))
                                        .py(px(5.0))
                                        .rounded(theme.radius_pill())
                                        .bg(theme.input_bg)
                                        .border_1()
                                        .border_color(theme.border_subtle)
                                        .cursor_pointer()
                                        .text_size(px(11.0))
                                        .text_color(theme.text_secondary)
                                        .hover(|s| s.bg(theme.hover_bg))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.trigger_save_banner_login(cx);
                                        }))
                                        .child("Keychain"),
                                )
                            })
                            .child(
                                div()
                                    .id("confirm-save-login-btn")
                                    .px(px(12.0))
                                    .py(px(5.0))
                                    .rounded(theme.radius_pill())
                                    .bg(if busy { theme.input_bg } else { theme.accent })
                                    .cursor_pointer()
                                    .text_size(px(11.0))
                                    .text_color(if busy {
                                        theme.text_muted
                                    } else {
                                        theme.accent_ink
                                    })
                                    .hover(|s| if busy { s } else { s.opacity(0.92) })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if has_1p_cli {
                                            this.trigger_save_banner_to_onepassword(cx);
                                        } else {
                                            this.trigger_save_banner_login(cx);
                                        }
                                    }))
                                    .child(if busy {
                                        "Saving…"
                                    } else if has_1p_cli {
                                        "Save to 1Password"
                                    } else {
                                        "Save"
                                    }),
                            ),
                    )
                    .into_any_element(),
            );
        }

        if self.inline_autofill.is_some() {
            return self.render_inline_autofill_menu(theme, cx);
        }

        if let Some(af) = self.autofill_banner.clone() {
            let user_display = if af.account.username.trim().is_empty() {
                "Saved account".to_owned()
            } else {
                af.account.username.clone()
            };
            let dismiss_host = af.host.clone();
            return Some(
                div()
                    .id("autofill-login-banner")
                    .occlude()
                    .absolute()
                    .top(px(14.0))
                    .right(px(16.0))
                    .flex()
                    .flex_col()
                    .w(px(banner_w))
                    .p(px(12.0))
                    .gap(px(8.0))
                    .rounded(theme.radius_xl())
                    .bg(gpui::Hsla {
                    a: 1.0,
                    ..theme.overlay_glass
                })
                    .border_1()
                    .border_color(theme.border_strong)
                    .shadow(theme.glass_popover_shadow())
                    .child(
                        self.pane_resize_handle(
                            "autofill-login-resize-left",
                            PaneResizeKind::LoginBannerWidth,
                            cx,
                        )
                        .absolute()
                        .left(px(0.0))
                        .top(px(8.0))
                        .bottom(px(8.0))
                        .w(px(8.0)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(icon_element(ICON_LOCK, theme.accent, 13.0))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text_primary)
                                            .child(format!("Sign in to {}", af.host)),
                                    ),
                            )
                            .child(icon_btn(
                                "dismiss-autofill-btn",
                                ICON_CLOSE,
                                theme,
                                cx.listener(move |this, _, _, cx| {
                                    this.dismissed_autofill_hosts.insert(dismiss_host.clone());
                                    this.autofill_banner = None;
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.text_secondary)
                            .child(format!(
                                "{user_display} · {}",
                                af.account.manager.label()
                            )),
                    )
                    .child(
                        div()
                            .id("banner-fill-touch-id-btn")
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .h(px(28.0))
                            .rounded(theme.radius_pill())
                            .bg(theme.accent)
                            .cursor_pointer()
                            .text_size(px(11.0))
                            .text_color(theme.accent_ink)
                            .hover(|s| s.opacity(0.92))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.trigger_touch_id_autofill(cx);
                            }))
                            .child(icon_element(ICON_KEY, theme.accent_ink, 11.5))
                            .child({
                                let warm = self
                                    .unlocked_autofill_cache
                                    .as_ref()
                                    .is_some_and(|(ch, cred, at)| {
                                        at.elapsed() < Duration::from_secs(120)
                                            && (ch == &af.host || cred.host == af.host)
                                    });
                                if warm {
                                    "Instant Fill (Touch ID active)"
                                } else if af.has_pass_input && !af.has_user_input {
                                    "Fill password with Touch ID (⌘\\)"
                                } else {
                                    "Fill with Touch ID (⌘\\)"
                                }
                            }),
                    )
                    .into_any_element(),
            );
        }

        if let Some((msg, is_error, _)) = self.login_banner_notice.clone() {
            return Some(
                div()
                    .id("login-banner-notice")
                    .occlude()
                    .absolute()
                    .top(px(14.0))
                    .right(px(16.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(7.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(theme.radius_pill())
                    .bg(gpui::Hsla {
                    a: 1.0,
                    ..theme.overlay_glass
                })
                    .border_1()
                    .border_color(if is_error {
                        theme.danger
                    } else {
                        theme.border_strong
                    })
                    .shadow(theme.glass_popover_shadow())
                    .child(div().size(px(6.0)).rounded_full().bg(if is_error {
                        theme.danger
                    } else {
                        theme.success
                    }))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(if is_error {
                                theme.danger
                            } else {
                                theme.text_primary
                            })
                            .child(msg),
                    )
                    .into_any_element(),
            );
        }

        None
    }

    fn render_profiles_popover(
        &self,
        theme: SolarTheme,
        vp_w: f32,
        vp_h: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dark = self.theme_mode == ThemeMode::Dark;
        let active_prof = self.active_user_profile();
        let is_guest = active_prof.is_ephemeral;
        let eff_w = self.pane_layout.effective_profiles_width(vp_w);
        let eff_h = self.pane_layout.effective_profiles_height(vp_h);
        let connected_names = self.sidebar.connected_provider_names();
        let endpoint_count = self.sidebar.custom_endpoints.endpoints().len();
        let other_profiles: Vec<_> = self
            .profile_registry
            .profiles()
            .iter()
            .filter(|p| p.id != active_prof.id)
            .cloned()
            .collect();
        let theme_pref = self.profile_settings.theme_pref;
        let restore_sess = self.profile_settings.startup_restore_session;
        let bm_bar = self.bookmarks.bar_visible;
        let auto_autofill = self.touch_id_auto_prompt;
        let active_speed = self.sidebar.active().config.speed_profile;
        let tab_ctx = self.sidebar.active().config.include_active_tab_context;
        let use_rlhf = self.sidebar.active().config.use_feedback_optimization;
        let edit_open = self.profile_edit_open && !is_guest;
        let create_open = self.profile_create_open;
        let create_color = self.profile_create_color;
        let edit_color = self.profile_edit_color;
        let copy_providers = self.profile_create_copy_providers;
        let confirm_del_id = self.profile_confirm_delete_id.clone();

        let outer = div()
            .id("profiles-popover")
            .occlude()
            .absolute()
            .top(px(14.0))
            .right(px(16.0))
            .flex()
            .flex_col()
            .w(px(eff_w))
            .overflow_hidden()
            .rounded(theme.radius_xl())
            .bg(theme.overlay_glass)
            .border_1()
            .border_color(theme.border_strong)
            .shadow(theme.glass_popover_shadow());
        let outer = if self.pane_layout.profiles_height_pinned {
            outer.h(px(eff_h))
        } else {
            outer.max_h(px(eff_h))
        };

        outer
            // Header (pinned)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .px(px(14.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(20.0))
                                    .rounded_full()
                                    .bg(rgb(active_prof.color.swatch_rgb(dark)))
                                    .text_size(px(9.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(active_prof.color.ink_rgb(dark)))
                                    .child(active_prof.monogram()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme.text_primary)
                                    .child("Profiles & Settings"),
                            ),
                    )
                    .child(icon_btn(
                        "close-profiles-btn",
                        ICON_CLOSE,
                        theme,
                        cx.listener(|this, _, _, cx| {
                            this.profiles_open = false;
                            this.profile_edit_open = false;
                            this.profile_create_open = false;
                            this.profile_confirm_delete_id = None;
                            cx.notify();
                        }),
                    )),
            )
            // Body (scrollable)
            .child(
                div()
                    .id("profiles-popover-body")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(12.0))
                    .gap(px(10.0))
                    // 1. Active Profile Card + Inline Customize
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .p(px(11.0))
                            .rounded(theme.radius_md())
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .flex_1()
                                            .min_w_0()
                                            .items_center()
                                            .gap(px(10.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_shrink_0()
                                                    .items_center()
                                                    .justify_center()
                                                    .size(px(36.0))
                                                    .rounded_full()
                                                    .bg(rgb(active_prof.color.swatch_rgb(dark)))
                                                    .text_size(px(13.0))
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(rgb(active_prof.color.ink_rgb(dark)))
                                                    .child(active_prof.monogram()),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .gap(px(1.0))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_row()
                                                            .items_center()
                                                            .gap(px(6.0))
                                                            .child(
                                                                div()
                                                                    .truncate()
                                                                    .text_size(px(13.0))
                                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                                    .text_color(theme.text_primary)
                                                                    .child(active_prof.name.clone()),
                                                            )
                                                            .when(is_guest, |el| {
                                                                el.child(
                                                                    div()
                                                                        .px(px(6.0))
                                                                        .py(px(1.0))
                                                                        .rounded(theme.radius_pill())
                                                                        .bg(theme.accent_soft)
                                                                        .text_size(px(9.0))
                                                                        .text_color(theme.accent_text)
                                                                        .child("Guest"),
                                                                )
                                                            }),
                                                    )
                                                    .child(
                                                        div()
                                                            .truncate()
                                                            .text_size(px(10.5))
                                                            .text_color(theme.text_muted)
                                                            .child(if active_prof.subtitle.is_empty() {
                                                                format!("ID: {}", active_prof.id)
                                                            } else {
                                                                active_prof.subtitle.clone()
                                                            }),
                                                    ),
                                            ),
                                    )
                                    .child(if is_guest {
                                        div()
                                            .id("exit-guest-profile-btn")
                                            .px(px(9.0))
                                            .py(px(4.0))
                                            .rounded(theme.radius_pill())
                                            .cursor_pointer()
                                            .bg(theme.surface_bg)
                                            .border_1()
                                            .border_color(theme.border)
                                            .text_size(px(10.5))
                                            .text_color(theme.text_primary)
                                            .hover(|s| s.bg(theme.hover_bg))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.switch_to_profile(
                                                    DEFAULT_PROFILE_ID.into(),
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .child("Exit Guest")
                                            .into_any_element()
                                    } else {
                                        div()
                                            .id("customize-profile-btn")
                                            .px(px(9.0))
                                            .py(px(4.0))
                                            .rounded(theme.radius_pill())
                                            .cursor_pointer()
                                            .bg(if edit_open {
                                                theme.accent_soft
                                            } else {
                                                theme.surface_bg
                                            })
                                            .border_1()
                                            .border_color(if edit_open {
                                                theme.accent
                                            } else {
                                                theme.border
                                            })
                                            .text_size(px(10.5))
                                            .text_color(if edit_open {
                                                theme.accent_text
                                            } else {
                                                theme.text_secondary
                                            })
                                            .hover(|s| s.bg(theme.hover_bg))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.profile_edit_open = !this.profile_edit_open;
                                                if this.profile_edit_open {
                                                    let cur = this.active_user_profile();
                                                    this.profile_edit_color = cur.color;
                                                    this.profile_edit_name_input
                                                        .update(cx, |i, cx| {
                                                            i.set_text(cur.name, cx);
                                                        });
                                                    this.profile_edit_subtitle_input
                                                        .update(cx, |i, cx| {
                                                            i.set_text(cur.subtitle, cx);
                                                        });
                                                    let fh = this
                                                        .profile_edit_name_input
                                                        .read(cx)
                                                        .focus_handle(cx);
                                                    window.focus(&fh, cx);
                                                }
                                                cx.notify();
                                            }))
                                            .child(if edit_open { "Done" } else { "Customize" })
                                            .into_any_element()
                                    }),
                            )
                            .when(edit_open, |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(6.0))
                                        .pt(px(6.0))
                                        .border_t_1()
                                        .border_color(theme.border_subtle)
                                        .child(
                                            div()
                                                .px(px(8.0))
                                                .py(px(5.0))
                                                .rounded(theme.radius_sm())
                                                .bg(theme.input_bg)
                                                .border_1()
                                                .border_color(theme.border_subtle)
                                                .child(self.profile_edit_name_input.clone()),
                                        )
                                        .child(
                                            div()
                                                .px(px(8.0))
                                                .py(px(5.0))
                                                .rounded(theme.radius_sm())
                                                .bg(theme.input_bg)
                                                .border_1()
                                                .border_color(theme.border_subtle)
                                                .child(self.profile_edit_subtitle_input.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .flex_wrap()
                                                .gap(px(6.0))
                                                .children(ProfileColor::all().iter().enumerate().map(
                                                    |(idx, &col)| {
                                                        let selected = col == edit_color;
                                                        div()
                                                            .id(("prof-edit-color", idx))
                                                            .size(px(18.0))
                                                            .rounded_full()
                                                            .cursor_pointer()
                                                            .bg(rgb(col.swatch_rgb(dark)))
                                                            .border_2()
                                                            .border_color(if selected {
                                                                theme.text_primary
                                                            } else {
                                                                gpui::transparent_black()
                                                            })
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.profile_edit_color = col;
                                                                    cx.notify();
                                                                },
                                                            ))
                                                    },
                                                )),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .justify_end()
                                                .gap(px(6.0))
                                                .child(
                                                    div()
                                                        .id("save-profile-edit-btn")
                                                        .px(px(11.0))
                                                        .py(px(4.5))
                                                        .rounded(theme.radius_pill())
                                                        .cursor_pointer()
                                                        .bg(theme.accent)
                                                        .text_size(px(10.5))
                                                        .text_color(theme.accent_ink)
                                                        .on_click(cx.listener(
                                                            |this, _, _, cx| {
                                                                let new_name = this
                                                                    .profile_edit_name_input
                                                                    .read(cx)
                                                                    .text();
                                                                let new_sub = this
                                                                    .profile_edit_subtitle_input
                                                                    .read(cx)
                                                                    .text();
                                                                this.profile_registry
                                                                    .update_profile(
                                                                        &this.active_profile_id,
                                                                        &new_name,
                                                                        &new_sub,
                                                                        this.profile_edit_color,
                                                                    );
                                                                this.profile_edit_open = false;
                                                                cx.notify();
                                                            },
                                                        ))
                                                        .child("Save"),
                                                ),
                                        ),
                                )
                            }),
                    )
                    // 2. AI Provider Connections Summary
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .p(px(10.0))
                            .rounded(theme.radius_md())
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(icon_element(ICON_KEY, theme.accent, 12.0))
                                            .child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .text_color(theme.text_muted)
                                                    .child("AI PROVIDER CONNECTIONS"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("prof-manage-providers-btn")
                                            .px(px(8.0))
                                            .py(px(2.5))
                                            .rounded(theme.radius_pill())
                                            .cursor_pointer()
                                            .bg(theme.accent_soft)
                                            .border_1()
                                            .border_color(theme.accent)
                                            .text_size(px(9.5))
                                            .text_color(theme.accent_text)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.profiles_open = false;
                                                this.sidebar.open = true;
                                                this.sidebar.providers_open = true;
                                                this.sidebar.launcher_open = false;
                                                this.sidebar.swarm_open = false;
                                                this.sidebar.settings_open = false;
                                                this.sidebar
                                                    .refresh_auth_store_for_profile(
                                                        &this.active_profile_id,
                                                    );
                                                this.discover_models_for_active_target(false, cx);
                                                cx.notify();
                                            }))
                                            .child("Manage Providers"),
                                    ),
                            )
                            .child(if connected_names.is_empty() && endpoint_count == 0 {
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child("No providers connected in this profile yet.")
                                    .into_any_element()
                            } else {
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .gap(px(5.0))
                                    .children(connected_names.into_iter().map(|label| {
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(4.0))
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded(theme.radius_pill())
                                            .bg(theme.success_soft)
                                            .text_size(px(10.0))
                                            .text_color(theme.success)
                                            .child(
                                                div().size(px(4.5)).rounded_full().bg(theme.success),
                                            )
                                            .child(label)
                                    }))
                                    .when(endpoint_count > 0, |el| {
                                        el.child(
                                            div()
                                                .px(px(7.0))
                                                .py(px(2.0))
                                                .rounded(theme.radius_pill())
                                                .bg(theme.input_bg)
                                                .text_size(px(10.0))
                                                .text_color(theme.text_secondary)
                                                .child(format!(
                                                    "+{endpoint_count} custom endpoint{}",
                                                    if endpoint_count == 1 { "" } else { "s" }
                                                )),
                                        )
                                    })
                                    .into_any_element()
                            }),
                    )
                    // 3. Profile Settings (persisted per profile)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .p(px(10.0))
                            .rounded(theme.radius_md())
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(theme.text_muted)
                                    .child("PROFILE SETTINGS"),
                            )
                            // Theme preference
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_secondary)
                                            .child("Appearance"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .gap(px(4.0))
                                            .children(ProfileThemePref::all().iter().enumerate().map(
                                                |(idx, &pref)| {
                                                    let selected = pref == theme_pref;
                                                    div()
                                                        .id(("prof-theme-pref", idx))
                                                        .px(px(8.0))
                                                        .py(px(2.5))
                                                        .rounded(theme.radius_pill())
                                                        .cursor_pointer()
                                                        .bg(if selected {
                                                            theme.accent_soft
                                                        } else {
                                                            theme.surface_bg
                                                        })
                                                        .border_1()
                                                        .border_color(if selected {
                                                            theme.accent
                                                        } else {
                                                            theme.border_subtle
                                                        })
                                                        .text_size(px(10.0))
                                                        .text_color(if selected {
                                                            theme.accent_text
                                                        } else {
                                                            theme.text_secondary
                                                        })
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                this.profile_settings.theme_pref =
                                                                    pref;
                                                                this.profile_settings
                                                                    .save_for_profile(
                                                                        &this.active_profile_id,
                                                                    );
                                                                let next_mode = match pref {
                                                                    ProfileThemePref::System => {
                                                                        this.theme_pinned = false;
                                                                        ThemeMode::from_appearance(
                                                                            window.appearance(),
                                                                        )
                                                                    }
                                                                    ProfileThemePref::Dark => {
                                                                        this.theme_pinned = true;
                                                                        ThemeMode::Dark
                                                                    }
                                                                    ProfileThemePref::Light => {
                                                                        this.theme_pinned = true;
                                                                        ThemeMode::Light
                                                                    }
                                                                };
                                                                this.apply_theme_mode(
                                                                    next_mode, cx,
                                                                );
                                                            },
                                                        ))
                                                        .child(pref.label())
                                                },
                                            )),
                                    ),
                            )
                            // Browser toggles
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .id("prof-toggle-restore")
                                            .px(px(8.0))
                                            .py(px(3.0))
                                            .rounded(theme.radius_pill())
                                            .cursor_pointer()
                                            .bg(if restore_sess {
                                                theme.success_soft
                                            } else {
                                                theme.surface_bg
                                            })
                                            .border_1()
                                            .border_color(if restore_sess {
                                                theme.success
                                            } else {
                                                theme.border_subtle
                                            })
                                            .text_size(px(10.0))
                                            .text_color(if restore_sess {
                                                theme.success
                                            } else {
                                                theme.text_muted
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.profile_settings.startup_restore_session =
                                                    !this.profile_settings.startup_restore_session;
                                                this.sync_profile_settings();
                                                cx.notify();
                                            }))
                                            .child(if restore_sess {
                                                "Restore Session: On"
                                            } else {
                                                "Restore Session: Off"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id("prof-toggle-bookmarks")
                                            .px(px(8.0))
                                            .py(px(3.0))
                                            .rounded(theme.radius_pill())
                                            .cursor_pointer()
                                            .bg(if bm_bar {
                                                theme.success_soft
                                            } else {
                                                theme.surface_bg
                                            })
                                            .border_1()
                                            .border_color(if bm_bar {
                                                theme.success
                                            } else {
                                                theme.border_subtle
                                            })
                                            .text_size(px(10.0))
                                            .text_color(if bm_bar {
                                                theme.success
                                            } else {
                                                theme.text_muted
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.bookmarks.toggle_bar();
                                                this.sync_profile_settings();
                                                cx.notify();
                                            }))
                                            .child(if bm_bar {
                                                "Bookmarks Bar: On"
                                            } else {
                                                "Bookmarks Bar: Off"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id("prof-toggle-autofill")
                                            .px(px(8.0))
                                            .py(px(3.0))
                                            .rounded(theme.radius_pill())
                                            .cursor_pointer()
                                            .bg(if auto_autofill {
                                                theme.success_soft
                                            } else {
                                                theme.surface_bg
                                            })
                                            .border_1()
                                            .border_color(if auto_autofill {
                                                theme.success
                                            } else {
                                                theme.border_subtle
                                            })
                                            .text_size(px(10.0))
                                            .text_color(if auto_autofill {
                                                theme.success
                                            } else {
                                                theme.text_muted
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.touch_id_auto_prompt =
                                                    !this.touch_id_auto_prompt;
                                                this.sync_profile_settings();
                                                cx.notify();
                                            }))
                                            .child(if auto_autofill {
                                                "Auto-Autofill: On"
                                            } else {
                                                "Auto-Autofill: Off"
                                            }),
                                    ),
                            )
                            // Agent defaults
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_secondary)
                                            .child("Agent Speed"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .gap(px(4.0))
                                            .children(AgentSpeedProfile::all().iter().enumerate().map(
                                                |(idx, &sp)| {
                                                    let selected = sp == active_speed;
                                                    div()
                                                        .id(("prof-speed-pref", idx))
                                                        .px(px(8.0))
                                                        .py(px(2.5))
                                                        .rounded(theme.radius_pill())
                                                        .cursor_pointer()
                                                        .bg(if selected {
                                                            theme.accent_soft
                                                        } else {
                                                            theme.surface_bg
                                                        })
                                                        .border_1()
                                                        .border_color(if selected {
                                                            theme.accent
                                                        } else {
                                                            theme.border_subtle
                                                        })
                                                        .text_size(px(10.0))
                                                        .text_color(if selected {
                                                            theme.accent_text
                                                        } else {
                                                            theme.text_secondary
                                                        })
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.sidebar
                                                                    .active_mut()
                                                                    .config
                                                                    .speed_profile = sp;
                                                                this.sync_profile_settings();
                                                                cx.notify();
                                                            },
                                                        ))
                                                        .child(sp.label())
                                                },
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .id("prof-toggle-tab-ctx")
                                            .px(px(8.0))
                                            .py(px(3.0))
                                            .rounded(theme.radius_pill())
                                            .cursor_pointer()
                                            .bg(if tab_ctx {
                                                theme.success_soft
                                            } else {
                                                theme.surface_bg
                                            })
                                            .border_1()
                                            .border_color(if tab_ctx {
                                                theme.success
                                            } else {
                                                theme.border_subtle
                                            })
                                            .text_size(px(10.0))
                                            .text_color(if tab_ctx {
                                                theme.success
                                            } else {
                                                theme.text_muted
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                let flag = &mut this
                                                    .sidebar
                                                    .active_mut()
                                                    .config
                                                    .include_active_tab_context;
                                                *flag = !*flag;
                                                this.sync_profile_settings();
                                                cx.notify();
                                            }))
                                            .child(if tab_ctx {
                                                "Tab Context: On"
                                            } else {
                                                "Tab Context: Off"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id("prof-toggle-rlhf")
                                            .px(px(8.0))
                                            .py(px(3.0))
                                            .rounded(theme.radius_pill())
                                            .cursor_pointer()
                                            .bg(if use_rlhf {
                                                theme.success_soft
                                            } else {
                                                theme.surface_bg
                                            })
                                            .border_1()
                                            .border_color(if use_rlhf {
                                                theme.success
                                            } else {
                                                theme.border_subtle
                                            })
                                            .text_size(px(10.0))
                                            .text_color(if use_rlhf {
                                                theme.success
                                            } else {
                                                theme.text_muted
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                let flag = &mut this
                                                    .sidebar
                                                    .active_mut()
                                                    .config
                                                    .use_feedback_optimization;
                                                *flag = !*flag;
                                                this.sync_profile_settings();
                                                cx.notify();
                                            }))
                                            .child(if use_rlhf {
                                                "Adaptive RLHF: On"
                                            } else {
                                                "Adaptive RLHF: Off"
                                            }),
                                    ),
                            )
                            // Actions row
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .gap(px(6.0))
                                    .pt(px(2.0))
                                    .child(
                                        div()
                                            .id("prof-open-agent-settings-btn")
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(4.0))
                                            .px(px(9.0))
                                            .py(px(4.0))
                                            .rounded(theme.radius_pill())
                                            .cursor_pointer()
                                            .bg(theme.surface_bg)
                                            .border_1()
                                            .border_color(theme.border_subtle)
                                            .text_size(px(10.0))
                                            .text_color(theme.text_secondary)
                                            .hover(|s| s.bg(theme.hover_bg))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.profiles_open = false;
                                                this.sidebar.open = true;
                                                this.sidebar.settings_open = true;
                                                this.sidebar.launcher_open = false;
                                                this.sidebar.providers_open = false;
                                                this.sidebar.swarm_open = false;
                                                this.discover_models_for_active_target(false, cx);
                                                cx.notify();
                                            }))
                                            .child(icon_element(ICON_SLIDERS, theme.text_muted, 10.5))
                                            .child("Agent Settings"),
                                    )
                                    .child(
                                        div()
                                            .id("prof-clear-data-btn")
                                            .px(px(9.0))
                                            .py(px(4.0))
                                            .rounded(theme.radius_pill())
                                            .cursor_pointer()
                                            .bg(theme.danger_soft)
                                            .border_1()
                                            .border_color(theme.danger)
                                            .text_size(px(10.0))
                                            .text_color(theme.danger)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.action_clear_browsing_data(
                                                    &ClearBrowsingData,
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .child("Clear Profile Data"),
                                    ),
                            ),
                    )
                    // 4. Other Profiles Switcher
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .p(px(10.0))
                            .rounded(theme.radius_md())
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(theme.text_muted)
                                    .child("SWITCH PROFILE"),
                            )
                            .children(other_profiles.into_iter().enumerate().map(|(idx, prof)| {
                                let pid_switch = prof.id.clone();
                                let pid_win = prof.id.clone();
                                let pid_del = prof.id.clone();
                                let is_default = prof.id == DEFAULT_PROFILE_ID;
                                let is_confirming_del = confirm_del_id.as_deref() == Some(&prof.id);
                                let prov_count =
                                    solar_agent::ProviderAuthStore::load_for_profile(&prof.id)
                                        .connected_providers()
                                        .len();
                                div()
                                    .id(("switch-profile-row", idx))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .p(px(7.0))
                                    .rounded(theme.radius_md())
                                    .bg(theme.surface_bg)
                                    .border_1()
                                    .border_color(theme.border_subtle)
                                    .hover(|s| s.bg(theme.hover_bg))
                                    .child(
                                        div()
                                            .id(("switch-profile-click", idx))
                                            .flex()
                                            .flex_row()
                                            .flex_1()
                                            .min_w_0()
                                            .items_center()
                                            .gap(px(8.0))
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.switch_to_profile(
                                                    pid_switch.clone(),
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_shrink_0()
                                                    .items_center()
                                                    .justify_center()
                                                    .size(px(26.0))
                                                    .rounded_full()
                                                    .bg(rgb(prof.color.swatch_rgb(dark)))
                                                    .text_size(px(10.0))
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(rgb(prof.color.ink_rgb(dark)))
                                                    .child(prof.monogram()),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .child(
                                                        div()
                                                            .truncate()
                                                            .text_size(px(11.5))
                                                            .text_color(theme.text_primary)
                                                            .child(prof.name.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .truncate()
                                                            .text_size(px(9.5))
                                                            .text_color(theme.text_muted)
                                                            .child(if prof.subtitle.is_empty() {
                                                                format!(
                                                                    "{prov_count} provider{}",
                                                                    if prov_count == 1 {
                                                                        ""
                                                                    } else {
                                                                        "s"
                                                                    }
                                                                )
                                                            } else {
                                                                format!(
                                                                    "{} · {prov_count} AI",
                                                                    prof.subtitle
                                                                )
                                                            }),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .flex_shrink_0()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(icon_btn(
                                                ("open-prof-win-btn", idx),
                                                ICON_DETACH,
                                                theme,
                                                cx.listener(move |this, _, _, cx| {
                                                    this.open_profile_in_new_window(
                                                        pid_win.clone(),
                                                        cx,
                                                    );
                                                }),
                                            ))
                                            .when(!is_default, |el| {
                                                el.child(
                                                    div()
                                                        .id(("delete-prof-btn", idx))
                                                        .px(px(6.0))
                                                        .py(px(2.5))
                                                        .rounded(theme.radius_pill())
                                                        .cursor_pointer()
                                                        .bg(if is_confirming_del {
                                                            theme.danger
                                                        } else {
                                                            gpui::transparent_black()
                                                        })
                                                        .text_size(px(9.5))
                                                        .text_color(if is_confirming_del {
                                                            theme.accent_ink
                                                        } else {
                                                            theme.text_muted
                                                        })
                                                        .hover(|s| {
                                                            s.bg(theme.danger_soft)
                                                                .text_color(theme.danger)
                                                        })
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                if this
                                                                    .profile_confirm_delete_id
                                                                    .as_deref()
                                                                    == Some(&pid_del)
                                                                {
                                                                    cef_runtime::drop_profile_request_context(&pid_del);
                                                                    this.profile_registry
                                                                        .delete_profile(&pid_del);
                                                                    this.profile_confirm_delete_id =
                                                                        None;
                                                                } else {
                                                                    this.profile_confirm_delete_id =
                                                                        Some(pid_del.clone());
                                                                }
                                                                cx.notify();
                                                            },
                                                        ))
                                                        .child(if is_confirming_del {
                                                            "Confirm"
                                                        } else {
                                                            "Delete"
                                                        }),
                                                )
                                            }),
                                    )
                            }))
                            .when(!is_guest, |el| {
                                el.child(
                                    div()
                                        .id("open-guest-profile-btn")
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .px(px(9.0))
                                        .py(px(6.0))
                                        .rounded(theme.radius_md())
                                        .cursor_pointer()
                                        .bg(theme.surface_bg)
                                        .border_1()
                                        .border_color(theme.border_subtle)
                                        .hover(|s| s.bg(theme.hover_bg))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.switch_to_profile(
                                                GUEST_PROFILE_ID.into(),
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(8.0))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .size(px(22.0))
                                                        .rounded_full()
                                                        .bg(rgb(ProfileColor::Slate.swatch_rgb(dark)))
                                                        .text_size(px(9.5))
                                                        .text_color(rgb(ProfileColor::Slate.ink_rgb(dark)))
                                                        .child("G"),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(11.5))
                                                        .text_color(theme.text_secondary)
                                                        .child("Guest Profile (ephemeral)"),
                                                ),
                                        ),
                                )
                            }),
                    )
                    // 5. + Add Profile Creator
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .p(px(10.0))
                            .rounded(theme.radius_md())
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .child(
                                div()
                                    .id("toggle-add-profile-btn")
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.profile_create_open = !this.profile_create_open;
                                        if this.profile_create_open {
                                            this.profile_create_name_input
                                                .update(cx, |i, cx| i.clear(cx));
                                            this.profile_create_subtitle_input
                                                .update(cx, |i, cx| i.clear(cx));
                                            let fh = this
                                                .profile_create_name_input
                                                .read(cx)
                                                .focus_handle(cx);
                                            window.focus(&fh, cx);
                                        }
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(icon_element(ICON_PLUS, theme.accent, 12.0))
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(theme.text_primary)
                                                    .child("Add Profile"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .text_color(theme.text_muted)
                                            .child(if create_open { "Hide" } else { "New" }),
                                    ),
                            )
                            .when(create_open, |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(7.0))
                                        .pt(px(5.0))
                                        .border_t_1()
                                        .border_color(theme.border_subtle)
                                        .child(
                                            div()
                                                .px(px(8.0))
                                                .py(px(5.0))
                                                .rounded(theme.radius_sm())
                                                .bg(theme.input_bg)
                                                .border_1()
                                                .border_color(theme.border_subtle)
                                                .child(self.profile_create_name_input.clone()),
                                        )
                                        .child(
                                            div()
                                                .px(px(8.0))
                                                .py(px(5.0))
                                                .rounded(theme.radius_sm())
                                                .bg(theme.input_bg)
                                                .border_1()
                                                .border_color(theme.border_subtle)
                                                .child(self.profile_create_subtitle_input.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .flex_wrap()
                                                .gap(px(6.0))
                                                .children(ProfileColor::all().iter().enumerate().map(
                                                    |(idx, &col)| {
                                                        let selected = col == create_color;
                                                        div()
                                                            .id(("prof-new-color", idx))
                                                            .size(px(18.0))
                                                            .rounded_full()
                                                            .cursor_pointer()
                                                            .bg(rgb(col.swatch_rgb(dark)))
                                                            .border_2()
                                                            .border_color(if selected {
                                                                theme.text_primary
                                                            } else {
                                                                gpui::transparent_black()
                                                            })
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.profile_create_color = col;
                                                                    cx.notify();
                                                                },
                                                            ))
                                                    },
                                                )),
                                        )
                                        .child(
                                            div()
                                                .id("prof-copy-providers-toggle")
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(6.0))
                                                .cursor_pointer()
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.profile_create_copy_providers =
                                                        !this.profile_create_copy_providers;
                                                    cx.notify();
                                                }))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .size(px(14.0))
                                                        .rounded(px(4.0))
                                                        .bg(if copy_providers {
                                                            theme.accent
                                                        } else {
                                                            theme.surface_bg
                                                        })
                                                        .border_1()
                                                        .border_color(if copy_providers {
                                                            theme.accent
                                                        } else {
                                                            theme.border
                                                        })
                                                        .when(copy_providers, |b| {
                                                            b.child(icon_element(
                                                                ICON_CHECK,
                                                                theme.accent_ink,
                                                                9.5,
                                                            ))
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(10.5))
                                                        .text_color(theme.text_secondary)
                                                        .child("Copy AI provider connections"),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .justify_end()
                                                .child(
                                                    div()
                                                        .id("create-and-switch-profile-btn")
                                                        .px(px(12.0))
                                                        .py(px(5.0))
                                                        .rounded(theme.radius_pill())
                                                        .cursor_pointer()
                                                        .bg(theme.accent)
                                                        .text_size(px(10.5))
                                                        .text_color(theme.accent_ink)
                                                        .on_click(cx.listener(
                                                            |this, _, window, cx| {
                                                                let name = this
                                                                    .profile_create_name_input
                                                                    .read(cx)
                                                                    .text();
                                                                let sub = this
                                                                    .profile_create_subtitle_input
                                                                    .read(cx)
                                                                    .text();
                                                                let copy_from = if this
                                                                    .profile_create_copy_providers
                                                                    && this.active_profile_id
                                                                        != GUEST_PROFILE_ID
                                                                {
                                                                    Some(
                                                                        this.active_profile_id
                                                                            .clone(),
                                                                    )
                                                                } else {
                                                                    None
                                                                };
                                                                let created = this
                                                                    .profile_registry
                                                                    .create_profile(
                                                                        &name,
                                                                        &sub,
                                                                        this.profile_create_color,
                                                                        copy_from.as_deref(),
                                                                    );
                                                                this.switch_to_profile(
                                                                    created.id, window, cx,
                                                                );
                                                            },
                                                        ))
                                                        .child("Create & Switch"),
                                                ),
                                        ),
                                )
                            }),
                    ),
            )
            // 2D Resize handles (left, bottom, bottom-left corner)
            .child(
                self.pane_resize_handle(
                    "profiles-resize-left",
                    PaneResizeKind::ProfilesWidth,
                    cx,
                )
                .absolute()
                .left(px(0.0))
                .top(px(12.0))
                .bottom(px(14.0))
                .w(px(8.0)),
            )
            .child(
                self.pane_resize_handle(
                    "profiles-resize-bottom",
                    PaneResizeKind::ProfilesHeight,
                    cx,
                )
                .absolute()
                .left(px(14.0))
                .right(px(12.0))
                .bottom(px(0.0))
                .h(px(8.0)),
            )
            .child(
                self.pane_resize_handle(
                    "profiles-resize-corner",
                    PaneResizeKind::ProfilesCorner,
                    cx,
                )
                .absolute()
                .left(px(0.0))
                .bottom(px(0.0))
                .size(px(14.0))
                .flex()
                .items_end()
                .justify_start()
                .p(px(3.0))
                .child(div().size(px(5.0)).rounded_full().bg(theme.border_strong)),
            )
    }

    fn render_downloads_popover(
        &self,
        theme: SolarTheme,
        vp_w: f32,
        vp_h: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let items = self.downloads.items().to_vec();
        let eff_w = self.pane_layout.effective_downloads_width(vp_w);
        let eff_h = self.pane_layout.effective_downloads_height(vp_h);
        let outer = div()
            .id("downloads-popover")
            .occlude()
            .absolute()
            .top(px(14.0))
            .right(px(16.0))
            .flex()
            .flex_col()
            .w(px(eff_w))
            .rounded(theme.radius_xl())
            .bg(theme.overlay_glass)
            .border_1()
            .border_color(theme.border_strong)
            .shadow(theme.glass_popover_shadow())
            .overflow_hidden();
        let outer = if self.pane_layout.downloads_height_pinned {
            outer.h(px(eff_h))
        } else {
            outer.max_h(px(eff_h))
        };
        outer
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .px(px(14.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(7.0))
                            .child(icon_element(ICON_DOWNLOAD, theme.accent, 14.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme.text_primary)
                                    .child("Downloads"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .when(!items.is_empty(), |el| {
                                el.child(
                                    div()
                                        .id("clear-downloads-btn")
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(theme.radius_pill())
                                        .cursor_pointer()
                                        .text_size(px(11.0))
                                        .text_color(theme.text_secondary)
                                        .hover(|s| {
                                            s.bg(theme.hover_bg).text_color(theme.text_primary)
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.downloads.clear_completed();
                                            cx.notify();
                                        }))
                                        .child("Clear"),
                                )
                            })
                            .child(icon_btn(
                                "close-downloads-btn",
                                ICON_CLOSE,
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.downloads.panel_open = false;
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            .child(
                div()
                    .id("downloads-popover-body")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(if items.is_empty() {
                        div()
                            .p(px(18.0))
                            .text_size(px(12.0))
                            .text_color(theme.text_muted)
                            .child(format!(
                                "No downloads yet. Files save to {}",
                                self.downloads.download_dir.display()
                            ))
                            .into_any_element()
                    } else {
                        div()
                            .flex()
                            .flex_col()
                            .p(px(8.0))
                            .gap(px(4.0))
                            .children(items.into_iter().enumerate().map(|(idx, dl)| {
                                let guid = dl.guid.clone();
                                let label = dl.progress_label();
                                let status_color = match dl.state {
                                    DownloadState::Completed => theme.success,
                                    DownloadState::Cancelled => theme.danger,
                                    DownloadState::InProgress => theme.accent,
                                };
                                div()
                                    .id(("dl-item", idx))
                                    .flex()
                                    .flex_col()
                                    .px(px(10.0))
                                    .py(px(8.0))
                                    .gap(px(2.0))
                                    .rounded(theme.radius_md())
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.hover_bg))
                                    .on_click(cx.listener(move |this, _, _, _| {
                                        this.downloads.reveal_in_finder(&guid);
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(12.0))
                                                    .text_color(theme.text_primary)
                                                    .child(dl.filename),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .size(px(6.0))
                                                    .rounded_full()
                                                    .bg(status_color),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .child(label),
                                    )
                            }))
                            .into_any_element()
                    }),
            )
            .child(
                self.pane_resize_handle(
                    "downloads-resize-left",
                    PaneResizeKind::DownloadsWidth,
                    cx,
                )
                .absolute()
                .left(px(0.0))
                .top(px(12.0))
                .bottom(px(14.0))
                .w(px(8.0)),
            )
            .child(
                self.pane_resize_handle(
                    "downloads-resize-bottom",
                    PaneResizeKind::DownloadsHeight,
                    cx,
                )
                .absolute()
                .left(px(14.0))
                .right(px(12.0))
                .bottom(px(0.0))
                .h(px(8.0)),
            )
            .child(
                self.pane_resize_handle(
                    "downloads-resize-corner",
                    PaneResizeKind::DownloadsCorner,
                    cx,
                )
                .absolute()
                .left(px(0.0))
                .bottom(px(0.0))
                .size(px(14.0))
                .flex()
                .items_end()
                .justify_start()
                .p(px(3.0))
                .child(div().size(px(5.0)).rounded_full().bg(theme.border_strong)),
            )
    }

    /// Minimalist Apple-HIG Start Page: serene centered composition, Liquid Glass search pill,
    /// clean monogram Favorites, and restrained workflow shortcuts.
    fn render_start_page(&self, theme: SolarTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let workflows = builtin_workflows();
        let bookmarks = self.bookmarks.items().to_vec();
        let engine_ver = self.engine_status.browser_version.clone();
        let connected = self.engine_status.connected;

        div()
            .id("start-page")
            .flex()
            .flex_col()
            .items_center()
            .size_full()
            .overflow_y_scroll()
            .bg(theme.viewport_bg)
            .px(px(36.0))
            .py(px(48.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(720.0))
                    .gap(px(32.0))
                    // Centered minimal Solar identity + Liquid Glass search trigger
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(18.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(12.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .size(px(42.0))
                                            .rounded(theme.radius_lg())
                                            .bg(theme.glass_pill_bg())
                                            .border_1()
                                            .border_color(theme.border_strong)
                                            .shadow(theme.glass_pill_shadow())
                                            .child(icon_element(ICON_SUN, theme.accent, 20.0)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(28.0))
                                            .text_color(theme.text_primary)
                                            .child("Solar"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("start-search-trigger")
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .w_full()
                                    .max_w(px(540.0))
                                    .h(px(44.0))
                                    .px(px(16.0))
                                    .rounded(theme.radius_pill())
                                    .cursor_pointer()
                                    .bg(theme.glass_pill_bg())
                                    .border_1()
                                    .border_color(theme.border_strong)
                                    .shadow(theme.glass_pill_shadow())
                                    .hover(|s| s.border_color(theme.accent))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let handle = this.omnibox.read(cx).focus_handle(cx);
                                        window.focus(&handle, cx);
                                        this.omnibox.update(cx, |i, cx| i.select_all_text(cx));
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(10.0))
                                            .child(icon_element(ICON_SEARCH, theme.text_muted, 15.0))
                                            .child(
                                                div()
                                                    .text_size(px(13.5))
                                                    .text_color(theme.text_muted)
                                                    .child("Search or enter website…"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded(theme.radius_xs())
                                            .bg(theme.input_bg)
                                            .border_1()
                                            .border_color(theme.border_subtle)
                                            .text_size(px(10.5))
                                            .text_color(theme.text_muted)
                                            .child("⌘L"),
                                    ),
                            ),
                    )
                    // Favorites — crisp 3-up monogram tiles
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme.text_muted)
                                    .child("Favorites"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .gap(px(10.0))
                                    .children(bookmarks.into_iter().enumerate().map(|(idx, bm)| {
                                        let url = bm.url.clone();
                                        let initial = bm
                                            .title
                                            .chars()
                                            .next()
                                            .map(|c| c.to_uppercase().to_string())
                                            .unwrap_or_else(|| "S".into());
                                        div()
                                            .id(("bookmark", idx))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .w(px(232.0))
                                            .p(px(11.0))
                                            .gap(px(11.0))
                                            .rounded(theme.radius_lg())
                                            .cursor_pointer()
                                            .bg(theme.card_bg)
                                            .border_1()
                                            .border_color(theme.border)
                                            .hover(|s| {
                                                s.bg(theme.hover_bg)
                                                    .border_color(theme.border_strong)
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.navigate_to(url.clone(), cx);
                                            }))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .size(px(32.0))
                                                    .rounded(theme.radius_md())
                                                    .bg(theme.input_bg)
                                                    .border_1()
                                                    .border_color(theme.border_subtle)
                                                    .text_size(px(13.0))
                                                    .text_color(theme.text_primary)
                                                    .child(initial),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .flex_1()
                                                    .overflow_hidden()
                                                    .gap(px(1.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(13.0))
                                                            .text_color(theme.text_primary)
                                                            .child(bm.title),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.0))
                                                            .text_color(theme.text_muted)
                                                            .child(bm.domain),
                                                    ),
                                            )
                                    })),
                            ),
                    )
                    // Agent Workflows — restrained 2-up action cards
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme.text_muted)
                                    .child("Workflows"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .gap(px(10.0))
                                    .children(workflows.into_iter().enumerate().map(|(idx, wf)| {
                                        let wf_clone = wf.clone();
                                        div()
                                            .id(("start-wf", idx))
                                            .flex()
                                            .flex_row()
                                            .items_start()
                                            .w(px(354.0))
                                            .p(px(13.0))
                                            .gap(px(11.0))
                                            .rounded(theme.radius_lg())
                                            .cursor_pointer()
                                            .bg(theme.card_bg)
                                            .border_1()
                                            .border_color(theme.border)
                                            .hover(|s| {
                                                s.bg(theme.hover_bg)
                                                    .border_color(theme.border_strong)
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.launch_workflow(&wf_clone, cx);
                                            }))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .size(px(28.0))
                                                    .rounded(theme.radius_sm())
                                                    .bg(theme.accent_soft)
                                                    .child(icon_element(
                                                        ICON_AGENT,
                                                        theme.accent,
                                                        13.0,
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .flex_1()
                                                    .gap(px(2.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(13.0))
                                                            .text_color(theme.text_primary)
                                                            .child(wf.title),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.5))
                                                            .text_color(theme.text_secondary)
                                                            .child(wf.subtitle),
                                                    ),
                                            )
                                    })),
                            ),
                    )
                    // Whisper-quiet status footer
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .pt(px(8.0))
                            .gap(px(8.0))
                            .child(div().size(px(5.0)).rounded_full().bg(if connected {
                                theme.success
                            } else if self.engine_status.error.is_some() {
                                theme.danger
                            } else {
                                theme.accent
                            }))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child(engine_ver),
                            )
                            .when_some(self.engine_status.error.clone(), |el, _| {
                                el.child(
                                    div()
                                        .id("restart-host-start-btn")
                                        .px(px(9.0))
                                        .py(px(3.0))
                                        .rounded(theme.radius_pill())
                                        .cursor_pointer()
                                        .bg(theme.card_bg)
                                        .border_1()
                                        .border_color(theme.border_strong)
                                        .text_size(px(11.0))
                                        .text_color(theme.text_primary)
                                        .hover(|s| s.bg(theme.hover_bg))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.restart_host(cx);
                                        }))
                                        .child("Restart Host"),
                                )
                            }),
                    ),
            )
    }

    fn render_permission_prompt(
        &self,
        theme: SolarTheme,
        vp_w: f32,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let perm = self.pending_permission.clone()?;
        let deny_key = (perm.origin.clone(), perm.label.clone());
        let allow_key = deny_key.clone();
        let eff_w = self.pane_layout.effective_permission_width(vp_w);
        Some(
            div()
                .id("permission-prompt-banner")
                .occlude()
                .absolute()
                .top(px(14.0))
                .left(px(16.0))
                .flex()
                .flex_col()
                .w(px(eff_w))
                .p(px(12.0))
                .gap(px(9.0))
                .rounded(theme.radius_xl())
                .bg(gpui::Hsla {
                    a: 1.0,
                    ..theme.overlay_glass
                })
                .border_1()
                .border_color(theme.border_strong)
                .shadow(theme.glass_popover_shadow())
                .child(
                    self.pane_resize_handle(
                        "permission-resize-right",
                        PaneResizeKind::PermissionWidth,
                        cx,
                    )
                    .absolute()
                    .right(px(0.0))
                    .top(px(8.0))
                    .bottom(px(8.0))
                    .w(px(8.0)),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(format!("{} wants {}", perm.host, perm.label)),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap(px(6.0))
                        .child(
                            div()
                                .id("perm-deny-btn")
                                .px(px(10.0))
                                .py(px(4.5))
                                .rounded(theme.radius_pill())
                                .bg(theme.input_bg)
                                .border_1()
                                .border_color(theme.border_subtle)
                                .cursor_pointer()
                                .text_size(px(10.5))
                                .text_color(theme.text_secondary)
                                .hover(|s| s.bg(theme.hover_bg))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.permission_decisions.insert(deny_key.clone(), false);
                                    cef_runtime::respond_permission_prompt(
                                        perm.id,
                                        perm.is_media,
                                        false,
                                    );
                                    this.pending_permission = None;
                                    cx.notify();
                                }))
                                .child("Deny"),
                        )
                        .child(
                            div()
                                .id("perm-allow-btn")
                                .px(px(12.0))
                                .py(px(4.5))
                                .rounded(theme.radius_pill())
                                .bg(theme.accent)
                                .cursor_pointer()
                                .text_size(px(10.5))
                                .text_color(theme.accent_ink)
                                .hover(|s| s.opacity(0.92))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.permission_decisions.insert(allow_key.clone(), true);
                                    cef_runtime::respond_permission_prompt(
                                        perm.id,
                                        perm.is_media,
                                        true,
                                    );
                                    this.pending_permission = None;
                                    cx.notify();
                                }))
                                .child("Allow"),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_model_enum_selector(
        &self,
        scope_id: &'static str,
        theme: SolarTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let target = self.sidebar.active_discovery_target();
        let catalog = self.sidebar.active_model_catalog().clone();
        let selection = self.sidebar.active_model_selection();
        let active_id = self.sidebar.active().config.model.clone();
        let is_open = self.sidebar.model_dropdown_open;

        let (trigger_label, is_loading, error_msg, models) = match catalog {
            ModelCatalogState::Idle => (
                "Discover models…".to_owned(),
                false,
                None,
                Vec::new(),
            ),
            ModelCatalogState::Loading => (
                "Discovering models…".to_owned(),
                true,
                None,
                Vec::new(),
            ),
            ModelCatalogState::Ready(list) => {
                let lbl = if list.is_empty() {
                    "No models discovered".to_owned()
                } else {
                    selection.label().to_owned()
                };
                (lbl, false, None, list)
            }
            ModelCatalogState::Error(err) => (
                "Discovery unavailable".to_owned(),
                false,
                Some(err),
                Vec::new(),
            ),
        };

        div()
            .flex()
            .flex_col()
            .gap(px(5.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child(format!("MODEL ({})", target.display_name().to_uppercase())),
                    )
                    .child(
                        div()
                            .id((scope_id, 1usize))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(20.0))
                            .rounded(theme.radius_sm())
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.hover_bg))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.discover_models_for_active_target(true, cx);
                            }))
                            .child(icon_element(
                                ICON_RELOAD,
                                if is_loading {
                                    theme.accent
                                } else {
                                    theme.text_muted
                                },
                                11.0,
                            )),
                    ),
            )
            .child(
                div()
                    .id((scope_id, 2usize))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(9.0))
                    .py(px(6.0))
                    .rounded(theme.radius_sm())
                    .cursor_pointer()
                    .bg(theme.surface_bg)
                    .border_1()
                    .border_color(if is_open {
                        theme.accent
                    } else {
                        theme.border_subtle
                    })
                    .hover(|s| s.border_color(theme.border_strong))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar.model_dropdown_open = !this.sidebar.model_dropdown_open;
                        if this.sidebar.model_dropdown_open
                            && matches!(
                                this.sidebar.active_model_catalog(),
                                ModelCatalogState::Idle | ModelCatalogState::Error(_)
                            )
                        {
                            this.discover_models_for_active_target(false, cx);
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(if models.is_empty() {
                                theme.text_muted
                            } else {
                                theme.text_primary
                            })
                            .truncate()
                            .child(trigger_label),
                    )
                    .child(icon_element(
                        if is_open {
                            ICON_CHEVRON_UP
                        } else {
                            ICON_CHEVRON_DOWN
                        },
                        theme.text_muted,
                        11.0,
                    )),
            )
            .when_some(error_msg, |el, msg| {
                el.child(
                    div()
                        .text_size(px(9.5))
                        .text_color(theme.danger)
                        .child(msg),
                )
            })
            .when(is_open && !models.is_empty(), |el| {
                let list_h = self.pane_layout.model_dropdown_height;
                let list_el = div()
                    .id((scope_id, 3usize))
                    .flex()
                    .flex_col()
                    .max_h(px(list_h))
                    .overflow_y_scroll()
                    .p(px(3.0))
                    .gap(px(2.0))
                    .rounded(theme.radius_sm())
                    .bg(theme.surface_bg)
                    .border_1()
                    .border_color(theme.border_strong);
                let list_el = if self.pane_layout.model_dropdown_height_pinned {
                    list_el.h(px(list_h))
                } else {
                    list_el
                };
                let handle_active = self.pane_resize_dragging
                    && self
                        .pane_resize_anchor
                        .is_some_and(|a| a.kind == PaneResizeKind::ModelDropdownHeight);
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .child(list_el.children(models.into_iter().enumerate().map(|(m_idx, model)| {
                            let selected = model.id == active_id;
                            let click_model = model.clone();
                            div()
                                .id((scope_id, 100usize + m_idx))
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .px(px(8.0))
                                .py(px(5.0))
                                .rounded(theme.radius_sm())
                                .cursor_pointer()
                                .bg(if selected {
                                    theme.accent_soft
                                } else {
                                    theme.surface_bg
                                })
                                .hover(|s| {
                                    if selected {
                                        s
                                    } else {
                                        s.bg(theme.hover_bg)
                                    }
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.sidebar.select_discovered_model(&click_model);
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .min_w_0()
                                        .gap(px(6.0))
                                        .child(
                                            div().size(px(5.0)).rounded_full().bg(if selected {
                                                theme.accent
                                            } else {
                                                gpui::transparent_black()
                                            }),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(10.5))
                                                .text_color(if selected {
                                                    theme.accent_text
                                                } else {
                                                    theme.text_primary
                                                })
                                                .truncate()
                                                .child(model.label.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(9.0))
                                        .text_color(theme.text_muted)
                                        .child(model.source.label()),
                                )
                        })))
                        .child(
                            self.pane_resize_handle(
                                "model-dropdown-resize-bottom",
                                PaneResizeKind::ModelDropdownHeight,
                                cx,
                            )
                            .flex()
                            .items_center()
                            .justify_center()
                            .h(px(8.0))
                            .w_full()
                            .group("model-resize-grp")
                            .child(
                                div()
                                    .w(px(36.0))
                                    .h(px(3.0))
                                    .rounded_full()
                                    .bg(if handle_active {
                                        theme.accent
                                    } else {
                                        theme.border
                                    })
                                    .group_hover("model-resize-grp", |s| {
                                        s.bg(theme.border_strong)
                                    }),
                            ),
                        ),
                )
            })
    }

    fn render_viewport(
        &self,
        theme: SolarTheme,
        vp_w: f32,
        vp_h: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let on_start = self.is_on_start_page();
        #[cfg(target_os = "macos")]
        let active_native_view = if self.native_mode {
            self.active_tab
                .and_then(|aid| self.native_tabs.get(&aid))
                .map(|ntv| ntv.native_view.clone())
        } else {
            None
        };
        #[cfg(not(target_os = "macos"))]
        let active_native_view: Option<()> = None;
        let showing_native = !on_start && active_native_view.is_some();
        let frame = self.current_frame.clone();
        let bounds_observer = ViewportBoundsObserver {
            shared_bounds: Arc::clone(&self.viewport_bounds),
            shared_scale: Arc::clone(&self.viewport_scale),
        };

        div()
            .id("browser-viewport")
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .size_full()
            .rounded(theme.radius_xl())
            .overflow_hidden()
            .when(showing_native, |el| el.p(px(1.0)))
            .when(!showing_native, |el| {
                el.bg(theme.viewport_bg)
                    .border_1()
                    .border_color(theme.border)
                    .shadow(theme.glass_panel_shadow())
            })
            .track_focus(&self.viewport_focus)
            .when(!on_start && !showing_native, |el| {
                el.on_mouse_down(MouseButton::Left, cx.listener(Self::on_viewport_mouse_down))
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::on_viewport_mouse_down))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_viewport_mouse_up))
                    .on_mouse_up(MouseButton::Right, cx.listener(Self::on_viewport_mouse_up))
                    .on_mouse_move(cx.listener(Self::on_viewport_mouse_move))
                    .on_scroll(cx.listener(Self::on_viewport_scroll))
                    .on_key_down(cx.listener(Self::on_viewport_key_down))
            })
            .child(
                // Inner content wrapper inside 1px inset so ViewportBoundsObserver measures
                // exact drawable inner pixels (no 2px border resampling blur on the rendered view).
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .size_full()
                    .child(div().absolute().inset_0().child(bounds_observer))
                    .child(if on_start {
                        self.render_start_page(theme, cx).into_any_element()
                    } else if let Some(_nv) = active_native_view {
                        #[cfg(target_os = "macos")]
                        {
                            _nv.into_any_element()
                        }
                        #[cfg(not(target_os = "macos"))]
                        {
                            div().into_any_element()
                        }
                    } else if let Some(render_img) = frame {
                        img(render_img)
                            .size_full()
                            .rounded(theme.radius_xl())
                            .object_fit(gpui::ObjectFit::Fill)
                            .into_any_element()
                    } else {
                        div()
                            .flex()
                            .flex_col()
                            .size_full()
                            .items_center()
                            .justify_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .text_color(theme.text_primary)
                                    .child(if self.engine_status.error.is_some() {
                                        "Chromium host disconnected"
                                    } else {
                                        "Loading page…"
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_muted)
                                    .child(
                                        self.current_active_tab()
                                            .map(|t| t.url.clone())
                                            .unwrap_or_default(),
                                    ),
                            )
                            .when(self.engine_status.error.is_some(), |el| {
                                el.child(
                                    div()
                                        .id("restart-host-vp-btn")
                                        .px(px(14.0))
                                        .py(px(7.0))
                                        .rounded(theme.radius_pill())
                                        .cursor_pointer()
                                        .bg(theme.accent)
                                        .text_size(px(12.0))
                                        .text_color(theme.accent_ink)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.restart_host(cx);
                                        }))
                                        .child("Restart Chromium Host"),
                                )
                            })
                            .into_any_element()
                    }),
            )
            .when(showing_native, |el| {
                #[cfg(target_os = "macos")]
                {
                    el.child(render_native_viewport_corner_mask(theme))
                }
                #[cfg(not(target_os = "macos"))]
                {
                    el
                }
            })
            .when(self.find_bar.open, |el| {
                el.child(self.render_find_bar(theme, vp_w, cx))
            })
            .when(self.downloads.panel_open && !self.find_bar.open, |el| {
                el.child(self.render_downloads_popover(theme, vp_w, vp_h, cx))
            })
            .when(self.passwords_open && !self.find_bar.open, |el| {
                el.child(self.render_passwords_popover(theme, vp_w, vp_h, cx))
            })
            .when(
                self.profiles_open
                    && !self.passwords_open
                    && !self.downloads.panel_open
                    && !self.find_bar.open,
                |el| el.child(self.render_profiles_popover(theme, vp_w, vp_h, cx)),
            )
            .when(
                !self.profiles_open
                    && !self.passwords_open
                    && !self.downloads.panel_open
                    && !self.find_bar.open,
                |el| el.children(self.render_login_banners(theme, vp_w, cx)),
            )
            .children(self.render_permission_prompt(theme, vp_w, cx))
            .when(self.pane_resize_dragging && cx.has_active_drag(), |el| {
                if let Some(anchor) = self.pane_resize_anchor {
                    el.child(
                        div()
                            .id("pane-resize-shield")
                            .occlude()
                            .absolute()
                            .inset_0()
                            .cursor(anchor.kind.cursor_style()),
                    )
                } else {
                    el
                }
            })
    }

    /// Floating Liquid Glass Agent Inspector: chat-first interface with `+` Agent Launcher,
    /// custom CLI tool builder, and built-in OAuth / AI Provider sign-in.
    fn render_agent_sidebar(
        &self,
        theme: SolarTheme,
        win_w: f32,
        win_h: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active_thread = self.sidebar.active();
        let active_harness = active_thread.config.harness.clone();
        let active_provider = active_thread.config.provider;
        let active_model = active_thread.config.model.clone();
        let include_tab_ctx = active_thread.config.include_active_tab_context;
        let settings_open = self.sidebar.settings_open;
        let launcher_open = self.sidebar.launcher_open;
        let providers_open = self.sidebar.providers_open;
        let swarm_open = self.sidebar.swarm_open;
        let any_drawer_open = launcher_open || providers_open || swarm_open || settings_open;
        let custom_form_open = self.sidebar.custom_form_open;
        let workflows = builtin_workflows();
        let meter = &active_thread.meter;
        let compact_meter = format!(
            "{} steps · {} tok · ${:.3}",
            meter.steps,
            meter.input_tokens + meter.output_tokens,
            meter.estimated_cost_usd
        );

        let header_subtitle = match &active_harness {
            HarnessKind::ExternalCli(cli) => {
                let model_lbl = match self.sidebar.active_model_selection() {
                    solar_agent::ModelSelection::Discovered { model, .. } => model.label,
                    solar_agent::ModelSelection::Unselected => {
                        active_thread.config.speed_profile.label().to_owned()
                    }
                };
                format!("{} · {model_lbl}", cli.label())
            }
            HarnessKind::CustomCli(c) => format!("{} · Custom CLI", c.name),
            HarnessKind::Swarm(cfg) => {
                format!("{} · {} workers", cfg.name, cfg.enabled_workers().len())
            }
            HarnessKind::Freehand | HarnessKind::BrowserAgent => {
                let short_model = match self.sidebar.active_model_selection() {
                    solar_agent::ModelSelection::Discovered { model, .. } => model.label,
                    solar_agent::ModelSelection::Unselected => active_model
                        .rsplit('/')
                        .next()
                        .unwrap_or(&active_model)
                        .to_owned(),
                };
                let prov_name = active_thread
                    .config
                    .custom_endpoint
                    .as_ref()
                    .map(|e| e.name.as_str())
                    .unwrap_or_else(|| active_provider.label());
                format!("{prov_name} · {short_model}")
            }
        };

        let installed_clis: Vec<_> = self
            .sidebar
            .detected_clis
            .iter()
            .filter(|c| c.is_installed())
            .cloned()
            .collect();

        let sidebar_w = self.pane_layout.effective_agent_sidebar_width(win_w);
        let composer_h = self.pane_layout.effective_agent_composer_height(win_h);
        let composer_expanded = composer_h > 50.0;
        let composer_draft = if composer_h >= 76.0 {
            self.agent_input.read(cx).text()
        } else {
            String::new()
        };
        let composer_active = self.pane_resize_dragging
            && self
                .pane_resize_anchor
                .is_some_and(|a| a.kind == PaneResizeKind::AgentComposerHeight);

        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(sidebar_w))
            .h_full()
            .min_h_0()
            .rounded(theme.radius_xl())
            .overflow_hidden()
            .bg(theme.sidebar_glass)
            .border_1()
            .border_color(theme.border)
            .shadow(theme.glass_panel_shadow())
            // Minimal Inspector Header
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .h(px(48.0))
                    .px(px(14.0))
                    .gap(px(8.0))
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .id("agent-header-subtitle-btn")
                            .flex()
                            .flex_row()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .items_center()
                            .gap(px(8.0))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_providers_drawer(cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .justify_center()
                                    .size(px(24.0))
                                    .rounded(theme.radius_sm())
                                    .bg(theme.accent_soft)
                                    .child(icon_element(ICON_AGENT, theme.accent, 13.0)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.5))
                                            .text_color(theme.text_primary)
                                            .child("Solar Agents"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .min_w_0()
                                            .items_center()
                                            .gap(px(5.0))
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .size(px(5.5))
                                                    .rounded_full()
                                                    .bg(if self.sidebar.running {
                                                        theme.accent
                                                    } else {
                                                        theme.success
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(10.5))
                                                    .text_color(theme.text_muted)
                                                    .child(header_subtitle),
                                            ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(2.0))
                            .child(icon_btn_tinted(
                                "launch-agent-btn",
                                ICON_PLUS,
                                if launcher_open {
                                    theme.accent
                                } else {
                                    theme.control_tint()
                                },
                                theme,
                                cx.listener(|this, _, _, cx| this.toggle_agent_launcher(cx)),
                            ))
                            .child(icon_btn_tinted(
                                "toggle-swarm-btn",
                                ICON_SWARM,
                                if swarm_open {
                                    theme.accent
                                } else {
                                    theme.control_tint()
                                },
                                theme,
                                cx.listener(|this, _, _, cx| this.toggle_swarm_drawer(cx)),
                            ))
                            .child(icon_btn_tinted(
                                "toggle-providers-btn",
                                ICON_KEY,
                                if providers_open {
                                    theme.accent
                                } else {
                                    theme.control_tint()
                                },
                                theme,
                                cx.listener(|this, _, _, cx| this.toggle_providers_drawer(cx)),
                            ))
                            .child(icon_btn_tinted(
                                "toggle-agent-settings-btn",
                                ICON_SLIDERS,
                                if settings_open {
                                    theme.accent
                                } else {
                                    theme.control_tint()
                                },
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.sidebar.settings_open = !this.sidebar.settings_open;
                                    if this.sidebar.settings_open {
                                        this.sidebar.launcher_open = false;
                                        this.sidebar.providers_open = false;
                                        this.sidebar.swarm_open = false;
                                        this.sidebar.model_dropdown_open = false;
                                        this.discover_models_for_active_target(false, cx);
                                    }
                                    cx.notify();
                                }),
                            ))
                            .child(icon_btn(
                                "close-sidebar-btn",
                                ICON_CLOSE,
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.sidebar.open = false;
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            // Multi-Thread Session Strip (when > 1 agent threads are open)
            .when(self.sidebar.threads.len() > 1, |el| {
                let active_idx = self.sidebar.active_thread;
                let total_threads = self.sidebar.threads.len();
                el.child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .flex_shrink_0()
                        .items_center()
                        .px(px(12.0))
                        .py(px(8.0))
                        .gap(px(6.0))
                        .border_b_1()
                        .border_color(theme.border_subtle)
                        .children(self.sidebar.threads.iter().enumerate().map(|(idx, th)| {
                            let is_active = idx == active_idx;
                            let mut pill = div()
                                .id(("agent-thread-pill", idx))
                                .flex()
                                .flex_row()
                                .flex_shrink_0()
                                .items_center()
                                .gap(px(6.0))
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(theme.radius_pill())
                                .cursor_pointer()
                                .text_size(px(10.5))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.sidebar.switch_thread(idx);
                                    this.chat_scroll.scroll_to_bottom();
                                    cx.notify();
                                }));
                            pill = if is_active {
                                pill.bg(theme.glass_pill_bg())
                                    .border_1()
                                    .border_color(theme.border_strong)
                                    .text_color(theme.text_primary)
                            } else {
                                pill.text_color(theme.text_muted)
                                    .hover(|s| s.bg(theme.hover_bg).text_color(theme.text_primary))
                            };
                            pill.child(th.title.clone()).when(total_threads > 1, |el| {
                                el.child(
                                    div()
                                        .id(("close-thread-btn", idx))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .size(px(14.0))
                                        .rounded_full()
                                        .hover(|s| s.bg(theme.hover_bg))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.sidebar.close_thread(idx);
                                            cx.notify();
                                        }))
                                        .child(icon_element(ICON_CLOSE, theme.text_muted, 9.0)),
                                )
                            })
                        })),
                )
            })
            // `+` Launch Agent Sheet (full-height scrollable — never crowds the chat below)
            .when(launcher_open, |el| {
                let custom_agents = self.sidebar.custom_store.agents().to_vec();
                el.child(
                    div()
                        .id("agent-launcher-drawer")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(14.0))
                        .py(px(14.0))
                        .gap(px(14.0))
                        .bg(theme.input_bg)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(theme.text_primary)
                                        .child("Launch Agent Session"),
                                )
                                .child(
                                    div()
                                        .id("close-launcher-sheet-btn")
                                        .px(px(9.0))
                                        .py(px(3.0))
                                        .rounded(theme.radius_pill())
                                        .cursor_pointer()
                                        .bg(theme.card_bg)
                                        .border_1()
                                        .border_color(theme.border)
                                        .text_size(px(10.5))
                                        .text_color(theme.text_secondary)
                                        .hover(|s| s.bg(theme.hover_bg))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.sidebar.launcher_open = false;
                                            cx.notify();
                                        }))
                                        .child("Back to Chat"),
                                ),
                        )
                        // Section 1: Installed CLI Harnesses
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(theme.text_muted)
                                        .child("LAUNCH CLI HARNESS"),
                                )
                                .children(self.sidebar.detected_clis.iter().enumerate().map(
                                    |(idx, det)| {
                                        let kind = det.kind;
                                        let installed = det.is_installed();
                                        div()
                                            .id(("launch-cli-row", idx))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .px(px(10.0))
                                            .py(px(7.0))
                                            .rounded(theme.radius_md())
                                            .cursor_pointer()
                                            .bg(theme.card_bg)
                                            .border_1()
                                            .border_color(theme.border_subtle)
                                            .hover(|s| {
                                                s.bg(theme.hover_bg)
                                                    .border_color(theme.border_strong)
                                            })
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.spawn_agent_session(
                                                    HarnessKind::ExternalCli(kind),
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(7.0))
                                                    .child(div().size(px(6.5)).rounded_full().bg(
                                                        if installed {
                                                            theme.success
                                                        } else {
                                                            theme.text_muted
                                                        },
                                                    ))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_col()
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.5))
                                                                    .text_color(theme.text_primary)
                                                                    .child(kind.label()),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_size(px(9.5))
                                                                    .text_color(theme.text_muted)
                                                                    .child(det.display_path()),
                                                            ),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .px(px(7.0))
                                                    .py(px(2.0))
                                                    .rounded(theme.radius_pill())
                                                    .bg(if installed {
                                                        theme.accent_soft
                                                    } else {
                                                        theme.surface_bg
                                                    })
                                                    .text_size(px(9.5))
                                                    .text_color(if installed {
                                                        theme.accent_text
                                                    } else {
                                                        theme.text_muted
                                                    })
                                                    .child(if installed {
                                                        "Launch"
                                                    } else {
                                                        "Missing"
                                                    }),
                                            )
                                    },
                                )),
                        )
                        // Section 2: Custom CLI Agents + Inline Definition Form
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(theme.text_muted)
                                                .child("CUSTOM CLI AGENTS"),
                                        )
                                        .child(
                                            div()
                                                .id("toggle-custom-cli-form-btn")
                                                .px(px(7.0))
                                                .py(px(2.0))
                                                .rounded(theme.radius_pill())
                                                .cursor_pointer()
                                                .bg(theme.accent_soft)
                                                .text_size(px(10.0))
                                                .text_color(theme.accent_text)
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.sidebar.custom_form_open =
                                                        !this.sidebar.custom_form_open;
                                                    if this.sidebar.custom_form_open {
                                                        let h = this
                                                            .custom_name_input
                                                            .read(cx)
                                                            .focus_handle(cx);
                                                        window.focus(&h, cx);
                                                    }
                                                    cx.notify();
                                                }))
                                                .child(if custom_form_open {
                                                    "Cancel"
                                                } else {
                                                    "+ Add CLI Tool"
                                                }),
                                        ),
                                )
                                .children(custom_agents.into_iter().enumerate().map(|(idx, agent)| {
                                    let id = agent.id;
                                    let agent_launch = agent.clone();
                                    let resolved = agent.resolve_binary().is_some();
                                    div()
                                        .id(("custom-cli-row", idx))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .px(px(10.0))
                                        .py(px(6.0))
                                        .rounded(theme.radius_md())
                                        .cursor_pointer()
                                        .bg(theme.card_bg)
                                        .border_1()
                                        .border_color(theme.border_subtle)
                                        .hover(|s| {
                                            s.bg(theme.hover_bg)
                                                .border_color(theme.border_strong)
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.spawn_agent_session(
                                                HarnessKind::CustomCli(agent_launch.clone()),
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(7.0))
                                                .child(div().size(px(6.0)).rounded_full().bg(
                                                    if resolved {
                                                        theme.success
                                                    } else {
                                                        theme.text_muted
                                                    },
                                                ))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_col()
                                                        .child(
                                                            div()
                                                                .text_size(px(11.5))
                                                                .text_color(theme.text_primary)
                                                                .child(agent.name.clone()),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_size(px(9.5))
                                                                .text_color(theme.text_muted)
                                                                .child(format!(
                                                                    "{} {}",
                                                                    agent.binary,
                                                                    agent.args_template
                                                                )),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .id(("del-custom-cli", idx))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .size(px(18.0))
                                                .rounded_full()
                                                .hover(|s| s.bg(theme.danger_soft))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.sidebar.remove_custom_agent(id);
                                                    cx.notify();
                                                }))
                                                .child(icon_element(
                                                    ICON_CLOSE,
                                                    theme.text_muted,
                                                    10.0,
                                                )),
                                        )
                                }))
                                .when(custom_form_open, |el| {
                                    el.child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .p(px(9.0))
                                            .gap(px(6.0))
                                            .rounded(theme.radius_md())
                                            .bg(theme.card_bg)
                                            .border_1()
                                            .border_color(theme.border_strong)
                                            .child(
                                                div()
                                                    .px(px(8.0))
                                                    .py(px(5.0))
                                                    .rounded(theme.radius_sm())
                                                    .bg(theme.surface_bg)
                                                    .border_1()
                                                    .border_color(theme.border_subtle)
                                                    .child(self.custom_name_input.clone()),
                                            )
                                            .child(
                                                div()
                                                    .px(px(8.0))
                                                    .py(px(5.0))
                                                    .rounded(theme.radius_sm())
                                                    .bg(theme.surface_bg)
                                                    .border_1()
                                                    .border_color(theme.border_subtle)
                                                    .child(self.custom_bin_input.clone()),
                                            )
                                            .child(
                                                div()
                                                    .px(px(8.0))
                                                    .py(px(5.0))
                                                    .rounded(theme.radius_sm())
                                                    .bg(theme.surface_bg)
                                                    .border_1()
                                                    .border_color(theme.border_subtle)
                                                    .child(self.custom_args_input.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(9.5))
                                                    .text_color(theme.text_muted)
                                                    .child(
                                                        "Placeholders: {prompt} {url} {cdp_url} {context_file}",
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .id("save-custom-cli-btn")
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .py(px(6.0))
                                                    .rounded(theme.radius_pill())
                                                    .cursor_pointer()
                                                    .bg(theme.accent)
                                                    .text_size(px(11.0))
                                                    .text_color(theme.accent_ink)
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.save_custom_cli_agent(Some(window), cx);
                                                    }))
                                                    .child("Save & Launch Custom CLI"),
                                            ),
                                    )
                                }),
                        )
                        // Section 3: Built-in Harnesses
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(theme.text_muted)
                                        .child("BUILT-IN BROWSER AGENTS"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .gap(px(6.0))
                                        .children([
                                            (
                                                "launch-freehand-btn",
                                                "Freehand",
                                                "Bash + tab JSON",
                                                HarnessKind::Freehand,
                                            ),
                                            (
                                                "launch-browser-agent-btn",
                                                "Browser Agent",
                                                "Live CDP tools",
                                                HarnessKind::BrowserAgent,
                                            ),
                                        ]
                                        .into_iter()
                                        .map(|(id, title, sub, harness)| {
                                            div()
                                                .id(id)
                                                .flex()
                                                .flex_col()
                                                .flex_1()
                                                .px(px(10.0))
                                                .py(px(7.0))
                                                .rounded(theme.radius_md())
                                                .cursor_pointer()
                                                .bg(theme.card_bg)
                                                .border_1()
                                                .border_color(theme.border_subtle)
                                                .hover(|s| {
                                                    s.bg(theme.hover_bg)
                                                        .border_color(theme.border_strong)
                                                })
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    this.spawn_agent_session(
                                                        harness.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                }))
                                                .child(
                                                    div()
                                                        .text_size(px(11.5))
                                                        .text_color(theme.text_primary)
                                                        .child(title),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(9.5))
                                                        .text_color(theme.text_muted)
                                                        .child(sub),
                                                )
                                        })),
                                ),
                        ),
                )
            })
            // Full-height Multi-Agent Swarm Config Sheet
            .when(swarm_open, |el| {
                el.child(self.render_swarm_config_sheet(theme, cx))
            })
            // Built-in OAuth & AI Providers Sheet (full-height scrollable + Discovered-Model Enum)
            .when(providers_open, |el| {
                let editing = self.sidebar.editing_token_provider;
                let status_msg = self.sidebar.oauth_status.clone();
                let pending_url = self.sidebar.oauth_pending_url.clone();
                let custom_endpoints = self.sidebar.custom_endpoints.endpoints().to_vec();
                let custom_ep_form_open = self.sidebar.custom_endpoint_form_open;
                let active_custom_ep_id = active_thread.config.custom_endpoint.as_ref().map(|e| e.id);
                el.child(
                    div()
                        .id("providers-oauth-drawer")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(14.0))
                        .py(px(14.0))
                        .gap(px(10.0))
                        .bg(theme.input_bg)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(theme.text_primary)
                                        .child("AI Providers & OAuth"),
                                )
                                .child(
                                    div()
                                        .id("close-providers-sheet-btn")
                                        .px(px(9.0))
                                        .py(px(3.0))
                                        .rounded(theme.radius_pill())
                                        .cursor_pointer()
                                        .bg(theme.card_bg)
                                        .border_1()
                                        .border_color(theme.border)
                                        .text_size(px(10.5))
                                        .text_color(theme.text_secondary)
                                        .hover(|s| s.bg(theme.hover_bg))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.sidebar.providers_open = false;
                                            cx.notify();
                                        }))
                                        .child("Back to Chat"),
                                ),
                        )
                        // Active Provider Discovered-Model Enum Selector
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .p(px(10.0))
                                .rounded(theme.radius_md())
                                .bg(theme.card_bg)
                                .border_1()
                                .border_color(theme.border_subtle)
                                .child(self.render_model_enum_selector("prov-model-enum", theme, cx)),
                        )
                        // Custom OpenAI-Compatible Endpoints (LM Studio, Groq, Together, vLLM, Fireworks, LiteLLM, etc.)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(theme.text_muted)
                                                .child("OPENAI-COMPATIBLE ENDPOINTS"),
                                        )
                                        .child(
                                            div()
                                                .id("toggle-custom-endpoint-form-btn")
                                                .px(px(8.0))
                                                .py(px(2.5))
                                                .rounded(theme.radius_pill())
                                                .cursor_pointer()
                                                .bg(theme.accent_soft)
                                                .text_size(px(10.0))
                                                .text_color(theme.accent_text)
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.sidebar.custom_endpoint_form_open =
                                                        !this.sidebar.custom_endpoint_form_open;
                                                    if this.sidebar.custom_endpoint_form_open {
                                                        let h = this
                                                            .endpoint_name_input
                                                            .read(cx)
                                                            .focus_handle(cx);
                                                        window.focus(&h, cx);
                                                    }
                                                    cx.notify();
                                                }))
                                                .child(if custom_ep_form_open {
                                                    "Cancel"
                                                } else {
                                                    "+ Add Endpoint"
                                                }),
                                        ),
                                )
                                .children(custom_endpoints.into_iter().enumerate().map(
                                    |(ep_idx, ep)| {
                                        let ep_id = ep.id;
                                        let ep_select = ep.clone();
                                        let is_cur_ep = active_custom_ep_id == Some(ep_id);
                                        div()
                                            .id(("custom-ep-row", ep_idx))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.0))
                                            .px(px(10.0))
                                            .py(px(7.0))
                                            .rounded(theme.radius_md())
                                            .bg(if is_cur_ep {
                                                theme.glass_pill_bg()
                                            } else {
                                                theme.card_bg.into()
                                            })
                                            .border_1()
                                            .border_color(if is_cur_ep {
                                                theme.accent
                                            } else {
                                                theme.border_subtle
                                            })
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .items_center()
                                                    .gap(px(7.0))
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .size(px(6.0))
                                                            .rounded_full()
                                                            .bg(theme.success),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_col()
                                                            .min_w_0()
                                                            .overflow_hidden()
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.5))
                                                                    .text_color(theme.text_primary)
                                                                    .truncate()
                                                                    .child(ep.name.clone()),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_size(px(9.5))
                                                                    .text_color(theme.text_muted)
                                                                    .truncate()
                                                                    .child(ep.base_url.clone()),
                                                            ),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .flex_shrink_0()
                                                    .items_center()
                                                    .gap(px(4.0))
                                                    .child(
                                                        div()
                                                            .id(("use-custom-ep-btn", ep_idx))
                                                            .px(px(8.0))
                                                            .py(px(2.5))
                                                            .rounded(theme.radius_pill())
                                                            .cursor_pointer()
                                                            .bg(if is_cur_ep {
                                                                theme.accent.into()
                                                            } else {
                                                                theme.glass_pill_bg()
                                                            })
                                                            .text_size(px(9.5))
                                                            .text_color(if is_cur_ep {
                                                                theme.accent_ink
                                                            } else {
                                                                theme.text_primary
                                                            })
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.select_custom_endpoint(
                                                                        ep_select.clone(),
                                                                        Some(window),
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child(if is_cur_ep {
                                                                "Active"
                                                            } else {
                                                                "Chat"
                                                            }),
                                                    )
                                                    .child(
                                                        div()
                                                            .id(("del-custom-ep-btn", ep_idx))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .size(px(18.0))
                                                            .rounded_full()
                                                            .cursor_pointer()
                                                            .hover(|s| s.bg(theme.danger_soft))
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.sidebar
                                                                        .remove_custom_endpoint(
                                                                            ep_id,
                                                                        );
                                                                    cx.notify();
                                                                },
                                                            ))
                                                            .child(icon_element(
                                                                ICON_CLOSE,
                                                                theme.text_muted,
                                                                9.5,
                                                            )),
                                                    ),
                                            )
                                    },
                                ))
                                .when(custom_ep_form_open, |el| {
                                    let presets = [
                                        ("LM Studio", "http://127.0.0.1:1234/v1", "local-model", ""),
                                        ("Groq", "https://api.groq.com/openai/v1", "llama-3.3-70b-versatile", "$GROQ_API_KEY"),
                                        ("Together", "https://api.together.xyz/v1", "meta-llama/Llama-3.3-70B-Instruct-Turbo", "$TOGETHER_API_KEY"),
                                        ("Fireworks", "https://api.fireworks.ai/inference/v1", "accounts/fireworks/models/deepseek-v3", "$FIREWORKS_API_KEY"),
                                        ("vLLM", "http://127.0.0.1:8000/v1", "default", ""),
                                        ("LiteLLM", "http://127.0.0.1:4000/v1", "gpt-4.1", "$LITELLM_API_KEY"),
                                    ];
                                    el.child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .p(px(10.0))
                                            .gap(px(6.0))
                                            .rounded(theme.radius_md())
                                            .bg(theme.card_bg)
                                            .border_1()
                                            .border_color(theme.border_strong)
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .flex_wrap()
                                                    .gap(px(4.0))
                                                    .children(presets.into_iter().enumerate().map(
                                                        |(p_idx, (n, u, m, k))| {
                                                            div()
                                                                .id(("ep-preset", p_idx))
                                                                .px(px(7.0))
                                                                .py(px(2.5))
                                                                .rounded(theme.radius_pill())
                                                                .cursor_pointer()
                                                                .bg(theme.surface_bg)
                                                                .border_1()
                                                                .border_color(theme.border_subtle)
                                                                .text_size(px(9.5))
                                                                .text_color(theme.text_secondary)
                                                                .hover(|s| {
                                                                    s.bg(theme.hover_bg)
                                                                        .text_color(
                                                                            theme.text_primary,
                                                                        )
                                                                })
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        this.prefill_custom_endpoint(
                                                                            n, u, m, k, cx,
                                                                        );
                                                                    },
                                                                ))
                                                                .child(n)
                                                        },
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .px(px(8.0))
                                                    .py(px(5.0))
                                                    .rounded(theme.radius_sm())
                                                    .bg(theme.surface_bg)
                                                    .border_1()
                                                    .border_color(theme.border_subtle)
                                                    .child(self.endpoint_name_input.clone()),
                                            )
                                            .child(
                                                div()
                                                    .px(px(8.0))
                                                    .py(px(5.0))
                                                    .rounded(theme.radius_sm())
                                                    .bg(theme.surface_bg)
                                                    .border_1()
                                                    .border_color(theme.border_subtle)
                                                    .child(self.endpoint_url_input.clone()),
                                            )
                                            .child(
                                                div()
                                                    .px(px(8.0))
                                                    .py(px(5.0))
                                                    .rounded(theme.radius_sm())
                                                    .bg(theme.surface_bg)
                                                    .border_1()
                                                    .border_color(theme.border_subtle)
                                                    .child(self.endpoint_model_input.clone()),
                                            )
                                            .child(
                                                div()
                                                    .px(px(8.0))
                                                    .py(px(5.0))
                                                    .rounded(theme.radius_sm())
                                                    .bg(theme.surface_bg)
                                                    .border_1()
                                                    .border_color(theme.border_subtle)
                                                    .child(self.endpoint_key_input.clone()),
                                            )
                                            .child(
                                                div()
                                                    .id("save-custom-endpoint-btn")
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .py(px(6.0))
                                                    .rounded(theme.radius_pill())
                                                    .cursor_pointer()
                                                    .bg(theme.accent)
                                                    .text_size(px(11.0))
                                                    .text_color(theme.accent_ink)
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.save_custom_endpoint(Some(window), cx);
                                                    }))
                                                    .child("Save & Chat"),
                                            ),
                                    )
                                }),
                        )
                        .when_some(status_msg, |el, msg| {
                            el.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .px(px(9.0))
                                    .py(px(6.0))
                                    .rounded(theme.radius_sm())
                                    .bg(theme.accent_soft)
                                    .border_1()
                                    .border_color(theme.accent)
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(theme.accent_text)
                                            .child(msg),
                                    )
                                    .when_some(pending_url, |el, url| {
                                        el.child(
                                            div()
                                                .id("open-oauth-system-browser-btn")
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .justify_center()
                                                .gap(px(5.0))
                                                .py(px(4.0))
                                                .px(px(8.0))
                                                .rounded(theme.radius_pill())
                                                .cursor_pointer()
                                                .bg(theme.accent)
                                                .text_size(px(10.0))
                                                .text_color(theme.accent_ink)
                                                .on_click(cx.listener(move |_, _, _, _| {
                                                    cef_runtime::open_external_target(&url);
                                                }))
                                                .child(
                                                    "Open in System Browser (for Google SSO)",
                                                ),
                                        )
                                    }),
                            )
                        })
                        .children(AgentSidebarState::all_providers().iter().enumerate().map(|(idx, &prov)| {
                            let connected = self.sidebar.is_provider_connected(prov);
                            let stored = self.sidebar.has_stored_token(prov);
                            let is_active = prov == active_provider
                                && !matches!(
                                    active_harness,
                                    HarnessKind::ExternalCli(_) | HarnessKind::CustomCli(_)
                                );
                            let is_cloud = ProviderKind::oauth_providers().contains(&prov);
                            let pkce_native = prov.supports_native_pkce_oauth();
                            let is_editing = editing == Some(prov);
                            let sub_label = self
                                .sidebar
                                .auth_store
                                .get(prov)
                                .and_then(|r| r.account_label.clone())
                                .unwrap_or_else(|| {
                                    if connected && !stored && !prov.env_key_names().is_empty() {
                                        format!("env: {}", prov.env_key_names()[0])
                                    } else {
                                        prov.default_model().to_owned()
                                    }
                                });

                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .id(("oauth-prov-row", idx))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.0))
                                        .px(px(10.0))
                                        .py(px(8.0))
                                        .rounded(theme.radius_md())
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let thread = this.sidebar.active_mut();
                                            if thread.config.provider != prov {
                                                thread.config.provider = prov;
                                                thread.config.model = prov.default_model().to_owned();
                                            }
                                            cx.notify();
                                        }))
                                        .bg(if is_active {
                                            theme.glass_pill_bg()
                                        } else {
                                            theme.card_bg.into()
                                        })
                                        .border_1()
                                        .border_color(if is_active {
                                            theme.accent
                                        } else {
                                            theme.border_subtle
                                        })
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .flex_1()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .items_center()
                                                .gap(px(7.0))
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .size(px(6.0))
                                                        .rounded_full()
                                                        .bg(if connected {
                                                            theme.success
                                                        } else {
                                                            theme.text_muted
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_col()
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .child(
                                                            div()
                                                                .text_size(px(11.5))
                                                                .text_color(theme.text_primary)
                                                                .child(prov.label()),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_size(px(9.5))
                                                                .text_color(theme.text_muted)
                                                                .truncate()
                                                                .child(sub_label),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .flex_shrink_0()
                                                .items_center()
                                                .gap(px(4.0))
                                                .when(is_cloud, |el| {
                                                    el.child(
                                                        div()
                                                            .id(("oauth-signin-btn", idx))
                                                            .px(px(7.0))
                                                            .py(px(2.5))
                                                            .rounded(theme.radius_pill())
                                                            .cursor_pointer()
                                                            .bg(if pkce_native {
                                                                theme.accent_soft
                                                            } else {
                                                                theme.surface_bg
                                                            })
                                                            .border_1()
                                                            .border_color(if pkce_native {
                                                                theme.accent
                                                            } else {
                                                                theme.border
                                                            })
                                                            .text_size(px(9.5))
                                                            .text_color(if pkce_native {
                                                                theme.accent_text
                                                            } else {
                                                                theme.text_secondary
                                                            })
                                                            .hover(|s| s.bg(theme.hover_bg))
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.start_provider_oauth(
                                                                        prov, window, cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child(if pkce_native {
                                                                "OAuth"
                                                            } else {
                                                                "Sign in"
                                                            }),
                                                    )
                                                    .child(
                                                        div()
                                                            .id(("paste-key-btn", idx))
                                                            .px(px(6.0))
                                                            .py(px(2.5))
                                                            .rounded(theme.radius_pill())
                                                            .cursor_pointer()
                                                            .bg(theme.surface_bg)
                                                            .border_1()
                                                            .border_color(theme.border_subtle)
                                                            .text_size(px(9.5))
                                                            .text_color(theme.text_muted)
                                                            .hover(|s| {
                                                                s.bg(theme.hover_bg)
                                                                    .text_color(theme.text_primary)
                                                            })
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.begin_paste_provider_token(
                                                                        prov, window, cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child("Key"),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .id(("use-prov-btn", idx))
                                                        .px(px(7.0))
                                                        .py(px(2.5))
                                                        .rounded(theme.radius_pill())
                                                        .cursor_pointer()
                                                        .bg(if is_active {
                                                            theme.accent.into()
                                                        } else {
                                                            theme.glass_pill_bg()
                                                        })
                                                        .text_size(px(9.5))
                                                        .text_color(if is_active {
                                                            theme.accent_ink
                                                        } else {
                                                            theme.text_primary
                                                        })
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                this.select_provider_for_chat(
                                                                    prov,
                                                                    Some(window),
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .child(if is_active {
                                                            "Active"
                                                        } else {
                                                            "Chat"
                                                        }),
                                                )
                                                .when(stored, |el| {
                                                    el.child(
                                                        div()
                                                            .id(("disconnect-prov-btn", idx))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .size(px(18.0))
                                                            .rounded_full()
                                                            .cursor_pointer()
                                                            .hover(|s| s.bg(theme.danger_soft))
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.sidebar
                                                                        .disconnect_provider(prov);
                                                                    cx.notify();
                                                                },
                                                            ))
                                                            .child(icon_element(
                                                                ICON_CLOSE,
                                                                theme.text_muted,
                                                                9.5,
                                                            )),
                                                    )
                                                }),
                                        ),
                                )
                                .when(is_editing, |el| {
                                    el.child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(5.0))
                                            .p(px(6.0))
                                            .rounded(theme.radius_sm())
                                            .bg(theme.surface_bg)
                                            .border_1()
                                            .border_color(theme.accent)
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .child(self.provider_token_input.clone()),
                                            )
                                            .child(
                                                div()
                                                    .id(("save-token-btn", idx))
                                                    .px(px(9.0))
                                                    .py(px(4.0))
                                                    .rounded(theme.radius_pill())
                                                    .cursor_pointer()
                                                    .bg(theme.accent)
                                                    .text_size(px(10.0))
                                                    .text_color(theme.accent_ink)
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.save_editing_provider_token(cx);
                                                    }))
                                                    .child("Save"),
                                            ),
                                    )
                                })
                        })),
                )
            })
            // Collapsible Settings Sheet (full-height scrollable with Discovered-Model Enum)
            .when(settings_open, |el| {
                let all_harnesses = self.sidebar.all_harnesses();
                let active_speed = active_thread.config.speed_profile;
                let use_feedback_opt = active_thread.config.use_feedback_optimization;
                let fb_stats = self.sidebar.feedback_store.stats();
                let fb_dir = self.sidebar.feedback_store.data_dir().to_path_buf();
                el.child(
                    div()
                        .id("agent-settings-drawer")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(14.0))
                        .py(px(14.0))
                        .gap(px(14.0))
                        .bg(theme.input_bg)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(theme.text_primary)
                                        .child("Agent Settings"),
                                )
                                .child(
                                    div()
                                        .id("close-settings-sheet-btn")
                                        .px(px(9.0))
                                        .py(px(3.0))
                                        .rounded(theme.radius_pill())
                                        .cursor_pointer()
                                        .bg(theme.card_bg)
                                        .border_1()
                                        .border_color(theme.border)
                                        .text_size(px(10.5))
                                        .text_color(theme.text_secondary)
                                        .hover(|s| s.bg(theme.hover_bg))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.sidebar.settings_open = false;
                                            cx.notify();
                                        }))
                                        .child("Back to Chat"),
                                ),
                        )
                        // Speed / Effort Profile for CLI & Swarm runs
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(theme.text_muted)
                                        .child("CLI Speed & Effort Profile"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .gap(px(5.0))
                                        .children(AgentSpeedProfile::all().iter().enumerate().map(
                                            |(s_idx, &sp)| {
                                                let selected = active_speed == sp;
                                                let mut pill = div()
                                                    .id(("settings-speed-pill", s_idx))
                                                    .px(px(10.0))
                                                    .py(px(4.0))
                                                    .rounded(theme.radius_pill())
                                                    .cursor_pointer()
                                                    .text_size(px(10.5))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        {
                                                            let thread = this.sidebar.active_mut();
                                                            thread.config.speed_profile = sp;
                                                            if matches!(
                                                                thread.config.harness,
                                                                HarnessKind::ExternalCli(
                                                                    ExternalCliKind::Antigravity
                                                                )
                                                            ) {
                                                                let target_model = sp.agy_model();
                                                                if let Some(
                                                                    ModelCatalogState::Ready(list),
                                                                ) = this
                                                                    .sidebar
                                                                    .model_catalogs
                                                                    .get("cli:agy")
                                                                    && list
                                                                        .iter()
                                                                        .any(|m| {
                                                                            m.id == target_model
                                                                        })
                                                                {
                                                                    this.sidebar
                                                                        .active_mut()
                                                                        .config
                                                                        .model =
                                                                        target_model.to_owned();
                                                                }
                                                            }
                                                        }
                                                        cx.notify();
                                                    }));
                                                pill = if selected {
                                                    pill.bg(theme.accent_soft)
                                                        .border_1()
                                                        .border_color(theme.accent)
                                                        .text_color(theme.accent_text)
                                                } else {
                                                    pill.bg(theme.card_bg)
                                                        .border_1()
                                                        .border_color(theme.border_subtle)
                                                        .text_color(theme.text_secondary)
                                                        .hover(|s| {
                                                            s.bg(theme.hover_bg)
                                                                .text_color(theme.text_primary)
                                                        })
                                                };
                                                pill.child(sp.label())
                                            },
                                        )),
                                ),
                        )
                        // RLHF / DPO Feedback Loop card
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .p(px(10.0))
                                .gap(px(7.0))
                                .rounded(theme.radius_md())
                                .bg(theme.card_bg)
                                .border_1()
                                .border_color(theme.border_subtle)
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_size(px(10.5))
                                                .text_color(theme.text_primary)
                                                .child("RLHF / DPO Feedback Loop"),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(theme.text_muted)
                                                .child(format!(
                                                    "+{} · -{} · {} DPO pairs",
                                                    fb_stats.up_count,
                                                    fb_stats.down_count,
                                                    fb_stats.dpo_pair_count
                                                )),
                                        ),
                                )
                                .when(!fb_stats.by_harness.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .children(fb_stats.by_harness.iter().take(3).map(
                                                |h| {
                                                    div()
                                                        .flex()
                                                        .flex_row()
                                                        .justify_between()
                                                        .text_size(px(9.5))
                                                        .text_color(theme.text_muted)
                                                        .child(h.harness.clone())
                                                        .child(format!(
                                                            "+{} / -{} ({:.1}s)",
                                                            h.up,
                                                            h.down,
                                                            h.avg_elapsed_ms as f64 / 1000.0
                                                        ))
                                                },
                                            )),
                                    )
                                })
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_wrap()
                                        .gap(px(5.0))
                                        .child(
                                            div()
                                                .id("toggle-feedback-opt-btn")
                                                .px(px(8.0))
                                                .py(px(3.5))
                                                .rounded(theme.radius_pill())
                                                .cursor_pointer()
                                                .bg(if use_feedback_opt {
                                                    theme.success_soft
                                                } else {
                                                    theme.surface_bg
                                                })
                                                .border_1()
                                                .border_color(if use_feedback_opt {
                                                    theme.success
                                                } else {
                                                    theme.border
                                                })
                                                .text_size(px(10.0))
                                                .text_color(if use_feedback_opt {
                                                    theme.success
                                                } else {
                                                    theme.text_muted
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    let flag = &mut this
                                                        .sidebar
                                                        .active_mut()
                                                        .config
                                                        .use_feedback_optimization;
                                                    *flag = !*flag;
                                                    cx.notify();
                                                }))
                                                .child(if use_feedback_opt {
                                                    "Adaptive Optimization: On"
                                                } else {
                                                    "Adaptive Optimization: Off"
                                                }),
                                        )
                                        .child(
                                            div()
                                                .id("export-dpo-btn")
                                                .px(px(8.0))
                                                .py(px(3.5))
                                                .rounded(theme.radius_pill())
                                                .cursor_pointer()
                                                .bg(theme.accent_soft)
                                                .border_1()
                                                .border_color(theme.accent)
                                                .text_size(px(10.0))
                                                .text_color(theme.accent_text)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.export_dpo_dataset(cx);
                                                }))
                                                .child("Export DPO JSONL"),
                                        )
                                        .child(
                                            div()
                                                .id("open-feedback-dir-btn")
                                                .px(px(8.0))
                                                .py(px(3.5))
                                                .rounded(theme.radius_pill())
                                                .cursor_pointer()
                                                .bg(theme.surface_bg)
                                                .border_1()
                                                .border_color(theme.border_subtle)
                                                .text_size(px(10.0))
                                                .text_color(theme.text_secondary)
                                                .hover(|s| s.bg(theme.hover_bg))
                                                .on_click(cx.listener(move |_, _, _, _| {
                                                    let _ = std::fs::create_dir_all(&fb_dir);
                                                    cef_runtime::open_folder_in_file_manager(&fb_dir);
                                                }))
                                                .child("Open Folder"),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .p(px(10.0))
                                .rounded(theme.radius_md())
                                .bg(theme.card_bg)
                                .border_1()
                                .border_color(theme.border_subtle)
                                .child(self.render_model_enum_selector("settings-model-enum", theme, cx)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(theme.text_muted)
                                        .child("Active Harness"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_wrap()
                                        .gap(px(4.0))
                                        .children(all_harnesses.into_iter().enumerate().map(
                                            |(idx, harness)| {
                                                let selected = harness == active_harness;
                                                let label = harness.label();
                                                let harness_click = harness.clone();
                                                let mut pill = div()
                                                    .id(("harness-pill", idx))
                                                    .px(px(9.0))
                                                    .py(px(4.0))
                                                    .rounded(theme.radius_pill())
                                                    .cursor_pointer()
                                                    .text_size(px(11.0))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.sidebar.active_mut().config.harness =
                                                            harness_click.clone();
                                                        this.sidebar.model_dropdown_open = false;
                                                        this.discover_models_for_active_target(
                                                            false, cx,
                                                        );
                                                        cx.notify();
                                                    }));
                                                pill = if selected {
                                                    pill.bg(theme.accent_soft)
                                                        .border_1()
                                                        .border_color(theme.accent)
                                                        .text_color(theme.accent_text)
                                                } else {
                                                    pill.text_color(theme.text_secondary)
                                                        .hover(|s| {
                                                            s.bg(theme.hover_bg)
                                                                .text_color(theme.text_primary)
                                                        })
                                                };
                                                pill.child(label)
                                            },
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .id("toggle-tab-ctx")
                                        .px(px(9.0))
                                        .py(px(3.0))
                                        .rounded(theme.radius_pill())
                                        .cursor_pointer()
                                        .bg(if include_tab_ctx {
                                            theme.success_soft
                                        } else {
                                            theme.card_bg
                                        })
                                        .border_1()
                                        .border_color(if include_tab_ctx {
                                            theme.success
                                        } else {
                                            theme.border
                                        })
                                        .text_size(px(10.5))
                                        .text_color(if include_tab_ctx {
                                            theme.success
                                        } else {
                                            theme.text_muted
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let c = &mut this
                                                .sidebar
                                                .active_mut()
                                                .config
                                                .include_active_tab_context;
                                            *c = !*c;
                                            cx.notify();
                                        }))
                                        .child(if include_tab_ctx {
                                            "Tab Context: On"
                                        } else {
                                            "Tab Context: Off"
                                        }),
                                )
                                .when(active_harness == HarnessKind::Freehand, |el| {
                                    el.child(
                                        div()
                                            .id("toggle-freehand-sandbox")
                                            .px(px(9.0))
                                            .py(px(3.0))
                                            .rounded(theme.radius_pill())
                                            .cursor_pointer()
                                            .bg(theme.card_bg)
                                            .border_1()
                                            .border_color(theme.border)
                                            .text_size(px(10.5))
                                            .text_color(theme.text_secondary)
                                            .hover(|s| s.bg(theme.hover_bg))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.sidebar.toggle_freehand_sandbox();
                                                cx.notify();
                                            }))
                                            .child(self.sidebar.sandbox_label()),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.text_muted)
                                .child(compact_meter.clone()),
                        ),
                )
            })
            // Chat-Style Timeline (only rendered when no full-height sheet is open — zero crowding!)
            .when(!any_drawer_open, |el| {
                el.child(if active_thread.items.is_empty() {
                    div()
                        .id("agent-empty-state")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .justify_center()
                        .px(px(18.0))
                        .py(px(16.0))
                        .gap(px(16.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(38.0))
                                    .rounded(theme.radius_lg())
                                    .bg(theme.glass_pill_bg())
                                    .border_1()
                                    .border_color(theme.border_strong)
                                    .shadow(theme.glass_pill_shadow())
                                    .child(icon_element(ICON_AGENT, theme.accent, 18.0)),
                            )
                            .child(
                                div()
                                    .text_size(px(14.5))
                                    .text_color(theme.text_primary)
                                    .child("How can Solar help?"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child(active_harness.short_description()),
                            ),
                    )
                    // Quick-launch pills for detected CLIs + Connect AI Providers
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .justify_center()
                            .gap(px(5.0))
                            .children(installed_clis.into_iter().enumerate().map(|(idx, det)| {
                                let kind = det.kind;
                                let is_cur = active_harness == HarnessKind::ExternalCli(kind);
                                div()
                                    .id(("quick-cli-pill", idx))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(5.0))
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(theme.radius_pill())
                                    .cursor_pointer()
                                    .bg(if is_cur {
                                        theme.accent_soft
                                    } else {
                                        theme.card_bg
                                    })
                                    .border_1()
                                    .border_color(if is_cur {
                                        theme.accent
                                    } else {
                                        theme.border
                                    })
                                    .text_size(px(10.5))
                                    .text_color(if is_cur {
                                        theme.accent_text
                                    } else {
                                        theme.text_secondary
                                    })
                                    .hover(|s| s.bg(theme.hover_bg))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.spawn_agent_session(
                                            HarnessKind::ExternalCli(kind),
                                            window,
                                            cx,
                                        );
                                    }))
                                    .child(div().size(px(5.5)).rounded_full().bg(theme.success))
                                    .child(kind.label())
                            }))
                            .child(
                                div()
                                    .id("quick-swarm-pill")
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(5.0))
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(theme.radius_pill())
                                    .cursor_pointer()
                                    .bg(theme.accent_soft)
                                    .border_1()
                                    .border_color(theme.accent)
                                    .text_size(px(10.5))
                                    .text_color(theme.accent_text)
                                    .hover(|s| s.bg(theme.hover_bg))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_swarm_drawer(cx);
                                    }))
                                    .child(icon_element(ICON_SWARM, theme.accent, 11.0))
                                    .child("Swarm"),
                            )
                            .child(
                                div()
                                    .id("quick-connect-providers-pill")
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(5.0))
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(theme.radius_pill())
                                    .cursor_pointer()
                                    .bg(theme.card_bg)
                                    .border_1()
                                    .border_color(theme.border)
                                    .text_size(px(10.5))
                                    .text_color(theme.text_secondary)
                                    .hover(|s| {
                                        s.bg(theme.hover_bg).text_color(theme.text_primary)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_providers_drawer(cx);
                                    }))
                                    .child(icon_element(ICON_KEY, theme.accent, 11.0))
                                    .child("Connect AI"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .children(workflows.into_iter().enumerate().map(|(idx, wf)| {
                                let wf_clone = wf.clone();
                                div()
                                    .id(("side-wf", idx))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .px(px(12.0))
                                    .py(px(8.5))
                                    .rounded(theme.radius_md())
                                    .cursor_pointer()
                                    .bg(theme.card_bg)
                                    .border_1()
                                    .border_color(theme.border)
                                    .hover(|s| {
                                        s.bg(theme.hover_bg)
                                            .border_color(theme.border_strong)
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.launch_workflow(&wf_clone, cx);
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(1.0))
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .text_color(theme.text_primary)
                                                    .child(wf.title),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .text_color(theme.text_muted)
                                                    .child(wf.subtitle),
                                            ),
                                    )
                                    .child(icon_element(ICON_FORWARD, theme.text_muted, 12.0))
                            })),
                    )
                    .into_any_element()
                } else {
                    let speaker_label = match &active_harness {
                        HarnessKind::ExternalCli(cli) => cli.label().to_owned(),
                        HarnessKind::CustomCli(c) => c.name.clone(),
                        HarnessKind::Swarm(cfg) => format!("Swarm · {}", cfg.name),
                        HarnessKind::Freehand | HarnessKind::BrowserAgent => {
                            format!("{} · {}", active_provider.label(), active_harness.label())
                        }
                    };
                    let waiting_for_reply = self.sidebar.running
                        && !matches!(
                            active_thread.items.last(),
                            Some(ThreadItem::Assistant { text, .. }) if !text.is_empty()
                        );
                    let copied_active = self
                        .copied_badge
                        .filter(|(_, at)| at.elapsed() < Duration::from_millis(1600))
                        .map(|(idx, _)| idx);
                    div()
                        .id("agent-timeline")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.chat_scroll)
                        .p(px(16.0))
                        .gap(px(12.0))
                        .children(active_thread.items.iter().enumerate().map(|(item_idx, item)| {
                            let is_copied = copied_active == Some(item_idx);
                            match item {
                            // Right-aligned User chat bubble with Copy & Reuse actions
                            ThreadItem::User { text, timestamp } => {
                                let text_copy = text.clone();
                                let text_reuse = text.clone();
                                div()
                                    .flex()
                                    .flex_col()
                                    .ml(px(30.0))
                                    .px(px(13.0))
                                    .py(px(9.0))
                                    .gap(px(5.0))
                                    .rounded(theme.radius_lg())
                                    .bg(theme.accent_soft)
                                    .border_1()
                                    .border_color(theme.accent)
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(theme.text_primary)
                                            .child(text.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(4.0))
                                                    .child(
                                                        div()
                                                            .id(("copy-user-prompt", item_idx))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .size(px(18.0))
                                                            .cursor_pointer()
                                                            .hover(|s| s.opacity(0.8))
                                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                                cx.write_to_clipboard(ClipboardItem::new_string(text_copy.clone()));
                                                                this.copied_badge = Some((item_idx, Instant::now()));
                                                                cx.notify();
                                                            }))
                                                            .child(icon_element(
                                                                if is_copied { ICON_CHECK } else { ICON_COPY },
                                                                if is_copied { theme.success } else { theme.text_muted },
                                                                12.0,
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .id(("reuse-user-prompt", item_idx))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .size(px(18.0))
                                                            .cursor_pointer()
                                                            .hover(|s| s.opacity(0.8))
                                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                                this.agent_input.update(cx, |i, cx| {
                                                                    i.set_text(text_reuse.clone(), cx);
                                                                });
                                                                let h = this.agent_input.read(cx).focus_handle(cx);
                                                                window.focus(&h, cx);
                                                                cx.notify();
                                                            }))
                                                            .child(icon_element(ICON_REUSE, theme.text_muted, 12.0)),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(9.5))
                                                    .text_color(theme.text_muted)
                                                    .child(
                                                        timestamp
                                                            .with_timezone(&Local)
                                                            .format("%H:%M")
                                                            .to_string(),
                                                    ),
                                            ),
                                    )
                                    .into_any_element()
                            }
                            // Compact tool pill showing live action detail
                            ThreadItem::Tool { name, input_preview, ok, .. } => {
                                let (badge, fg, bg) = match ok {
                                    Some(true) => ("Done", theme.success, theme.success_soft),
                                    Some(false) => ("Error", theme.danger, theme.danger_soft),
                                    None => ("Working…", theme.accent_text, theme.accent_soft),
                                };
                                let label = if input_preview.trim().is_empty() {
                                    name.clone()
                                } else {
                                    let short: String = input_preview.chars().take(180).collect();
                                    format!("{name} · {short}")
                                };
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .mr(px(18.0))
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(theme.radius_pill())
                                    .bg(theme.input_bg)
                                    .border_1()
                                    .border_color(theme.border_subtle)
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(10.0))
                                            .text_color(theme.text_muted)
                                            .child(label),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .px(px(7.0))
                                            .py(px(1.5))
                                            .rounded(theme.radius_pill())
                                            .bg(bg)
                                            .text_size(px(9.0))
                                            .text_color(fg)
                                            .child(badge),
                                    )
                                    .into_any_element()
                            }
                            // Live Hierarchical Swarm Control Board
                            ThreadItem::SwarmBoard { profile_name, hierarchy_label, nodes } => {
                                div()
                                    .flex()
                                    .flex_col()
                                    .p(px(10.0))
                                    .gap(px(6.0))
                                    .rounded(theme.radius_lg())
                                    .bg(theme.card_bg)
                                    .border_1()
                                    .border_color(theme.border_strong)
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .child(icon_element(ICON_SWARM, theme.accent, 12.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(11.0))
                                                            .text_color(theme.text_primary)
                                                            .child(profile_name.clone()),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(9.5))
                                                    .text_color(theme.text_muted)
                                                    .child(hierarchy_label.clone()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(4.0))
                                            .children(nodes.iter().map(|n| {
                                                let indent = match n.tier {
                                                    SwarmTier::Director => 0.0,
                                                    SwarmTier::Lead | SwarmTier::Critic => 12.0,
                                                    SwarmTier::Worker => 20.0,
                                                };
                                                let dot_color = match n.status {
                                                    SwarmNodeStatus::Queued => theme.text_muted,
                                                    SwarmNodeStatus::Running => theme.accent,
                                                    SwarmNodeStatus::Completed => theme.success,
                                                    SwarmNodeStatus::Failed | SwarmNodeStatus::Cancelled => theme.danger,
                                                };
                                                let meta = if n.elapsed_ms > 0 {
                                                    format!("{} · {:.1}s", n.status.label(), n.elapsed_ms as f64 / 1000.0)
                                                } else {
                                                    n.status.label().to_owned()
                                                };
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .pl(px(indent))
                                                    .gap(px(1.0))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_row()
                                                            .items_center()
                                                            .justify_between()
                                                            .gap(px(6.0))
                                                            .child(
                                                                div()
                                                                    .flex()
                                                                    .flex_row()
                                                                    .items_center()
                                                                    .min_w_0()
                                                                    .gap(px(6.0))
                                                                    .child(div().flex_shrink_0().size(px(6.0)).rounded_full().bg(dot_color))
                                                                    .child(
                                                                        div()
                                                                            .truncate()
                                                                            .text_size(px(10.5))
                                                                            .text_color(theme.text_primary)
                                                                            .child(format!("{} · {}", n.tier.label(), n.role)),
                                                                    ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .flex_shrink_0()
                                                                    .text_size(px(9.0))
                                                                    .text_color(theme.text_muted)
                                                                    .child(meta),
                                                            ),
                                                    )
                                                    .when(!n.summary.is_empty(), |el| {
                                                        el.child(
                                                            div()
                                                                .pl(px(12.0))
                                                                .truncate()
                                                                .text_size(px(9.5))
                                                                .text_color(theme.text_secondary)
                                                                .child(n.summary.clone()),
                                                        )
                                                    })
                                            })),
                                    )
                                    .into_any_element()
                            }
                            // Left-aligned Assistant chat bubble with Copy + Thumbs Up/Down RLHF/DPO bar
                            ThreadItem::Assistant {
                                text,
                                timestamp,
                                prompt,
                                rating,
                                feedback_reason,
                                feedback_tags_open,
                                elapsed_ms,
                                ..
                            } => {
                                let text_copy = text.clone();
                                let prompt_retry = prompt.clone();
                                let cur_rating = *rating;
                                let tags_open = *feedback_tags_open;
                                let cur_reason = feedback_reason.clone();
                                let reasons = ["Too slow", "Didn't automate", "Inaccurate", "Too verbose"];
                                div()
                                    .flex()
                                    .flex_col()
                                    .mr(px(14.0))
                                    .px(px(13.0))
                                    .py(px(10.0))
                                    .gap(px(6.0))
                                    .rounded(theme.radius_lg())
                                    .bg(theme.card_bg)
                                    .border_1()
                                    .border_color(theme.border)
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(5.0))
                                                    .child(icon_element(ICON_AGENT, theme.accent, 11.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(10.0))
                                                            .text_color(theme.text_muted)
                                                            .child(speaker_label.clone()),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(9.5))
                                                    .text_color(theme.text_muted)
                                                    .child(if *elapsed_ms > 0 {
                                                        format!(
                                                            "{} · {:.1}s",
                                                            timestamp.with_timezone(&Local).format("%H:%M"),
                                                            *elapsed_ms as f64 / 1000.0
                                                        )
                                                    } else {
                                                        timestamp.with_timezone(&Local).format("%H:%M").to_string()
                                                    }),
                                            ),
                                    )
                                    .child({
                                        let browser_entity = cx.entity().clone();
                                        crate::markdown::render_markdown_document(
                                            item_idx,
                                            text,
                                            theme,
                                            move |url, _window, cx| {
                                                browser_entity.update(cx, |this, cx| {
                                                    this.open_new_tab(&url, cx);
                                                });
                                            },
                                        )
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .pt(px(2.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .child(
                                                        div()
                                                            .id(("copy-assistant-msg", item_idx))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .size(px(18.0))
                                                            .cursor_pointer()
                                                            .hover(|s| s.opacity(0.8))
                                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                                let clean_copy = crate::markdown::sanitize_html_to_markdown(&text_copy);
                                                                cx.write_to_clipboard(ClipboardItem::new_string(clean_copy));
                                                                this.copied_badge = Some((item_idx, Instant::now()));
                                                                cx.notify();
                                                            }))
                                                            .child(icon_element(
                                                                if is_copied { ICON_CHECK } else { ICON_COPY },
                                                                if is_copied { theme.success } else { theme.text_muted },
                                                                12.0,
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .id(("thumb-up-btn", item_idx))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .size(px(18.0))
                                                            .cursor_pointer()
                                                            .hover(|s| s.opacity(0.8))
                                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                                this.rate_assistant_item(item_idx, FeedbackRating::Up, None, cx);
                                                            }))
                                                            .child(icon_element(
                                                                ICON_THUMB_UP,
                                                                if cur_rating == Some(FeedbackRating::Up) {
                                                                    theme.success
                                                                } else {
                                                                    theme.text_muted
                                                                },
                                                                12.0,
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .id(("thumb-down-btn", item_idx))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .size(px(18.0))
                                                            .cursor_pointer()
                                                            .hover(|s| s.opacity(0.8))
                                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                                this.rate_assistant_item(item_idx, FeedbackRating::Down, None, cx);
                                                            }))
                                                            .child(icon_element(
                                                                ICON_THUMB_DOWN,
                                                                if cur_rating == Some(FeedbackRating::Down) {
                                                                    theme.danger
                                                                } else {
                                                                    theme.text_muted
                                                                },
                                                                12.0,
                                                            )),
                                                    )
                                                    .when(!prompt_retry.is_empty(), |row| {
                                                        let p = prompt_retry.clone();
                                                        row.child(
                                                            div()
                                                                .id(("retry-dpo-btn", item_idx))
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .size(px(18.0))
                                                                .cursor_pointer()
                                                                .hover(|s| s.opacity(0.8))
                                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                                    this.start_agent_run(p.clone(), cx);
                                                                }))
                                                                .child(icon_element(ICON_RELOAD, theme.text_muted, 11.5)),
                                                        )
                                                    }),
                                            )
                                            .when_some(cur_reason.clone(), |el, r| {
                                                el.child(
                                                    div()
                                                        .text_size(px(9.0))
                                                        .text_color(theme.danger)
                                                        .child(r),
                                                )
                                            }),
                                    )
                                    .when(tags_open || cur_rating == Some(FeedbackRating::Down), |el| {
                                        el.child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .flex_wrap()
                                                .gap(px(8.0))
                                                .pt(px(2.0))
                                                .children(reasons.into_iter().enumerate().map(|(r_idx, label)| {
                                                    let selected = cur_reason.as_deref() == Some(label);
                                                    div()
                                                        .id(("fb-reason", item_idx * 10 + r_idx))
                                                        .cursor_pointer()
                                                        .text_size(px(9.5))
                                                        .text_color(if selected { theme.danger } else { theme.text_muted })
                                                        .hover(|s| s.text_color(theme.text_primary))
                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                            this.rate_assistant_item(
                                                                item_idx,
                                                                FeedbackRating::Down,
                                                                Some(label.to_owned()),
                                                                cx,
                                                            );
                                                        }))
                                                        .child(label)
                                                })),
                                        )
                                    })
                                    .into_any_element()
                            }
                            ThreadItem::Notice { text, is_error } => div()
                                .px(px(10.0))
                                .py(px(7.0))
                                .rounded(theme.radius_md())
                                .bg(if *is_error {
                                    theme.danger_soft
                                } else {
                                    theme.input_bg
                                })
                                .border_1()
                                .border_color(if *is_error {
                                    theme.danger
                                } else {
                                    theme.border_subtle
                                })
                                .text_size(px(11.0))
                                .text_color(if *is_error {
                                    theme.danger
                                } else {
                                    theme.text_secondary
                                })
                                .child(text.clone())
                                .into_any_element(),
                        }}))
                        .when(waiting_for_reply, |el| {
                            let phase = (self.thinking_tick % 6) as usize;
                            let elapsed_secs = self
                                .run_started_at
                                .map(|s| s.elapsed().as_secs_f32())
                                .unwrap_or(0.0);
                            let dot_alphas = [
                                if phase == 0 || phase == 1 { 1.0 } else { 0.28 },
                                if phase == 2 || phase == 3 { 1.0 } else { 0.28 },
                                if phase == 4 || phase == 5 { 1.0 } else { 0.28 },
                            ];
                            let dot_sizes = [
                                if phase == 0 || phase == 1 { 6.5 } else { 5.0 },
                                if phase == 2 || phase == 3 { 6.5 } else { 5.0 },
                                if phase == 4 || phase == 5 { 6.5 } else { 5.0 },
                            ];
                            el.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .mr(px(32.0))
                                    .px(px(13.0))
                                    .py(px(10.0))
                                    .rounded(theme.radius_lg())
                                    .bg(theme.card_bg)
                                    .border_1()
                                    .border_color(theme.border)
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(4.0))
                                                    .children((0..3).map(|i| {
                                                        let mut c = theme.accent;
                                                        c.a = dot_alphas[i];
                                                        div()
                                                            .size(px(dot_sizes[i]))
                                                            .rounded_full()
                                                            .bg(c)
                                                    })),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(theme.text_secondary)
                                                    .child(format!("{} is thinking", speaker_label)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .text_color(theme.text_muted)
                                            .child(format!("{elapsed_secs:.1}s")),
                                    ),
                            )
                        })
                        .into_any_element()
                })
            })
            // Resizable splitter above Liquid Glass Composer
            .child(
                self.pane_resize_handle(
                    "agent-composer-splitter",
                    PaneResizeKind::AgentComposerHeight,
                    cx,
                )
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .h(px(8.0))
                .w_full()
                .group("composer-split-grp")
                .child(
                    div()
                        .w(px(36.0))
                        .h(px(3.0))
                        .rounded_full()
                        .bg(if composer_active {
                            theme.accent
                        } else {
                            theme.border
                        })
                        .group_hover("composer-split-grp", |s| s.bg(theme.border_strong)),
                ),
            )
            // Liquid Glass Capsule / Expandable Card Composer
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .px(px(12.0))
                    .pb(px(12.0))
                    .pt(px(2.0))
                    .gap(px(6.0))
                    .when(self.sidebar.running || meter.steps > 0, |el| {
                        el.child(
                            div()
                                .px(px(6.0))
                                .text_size(px(10.5))
                                .text_color(theme.text_muted)
                                .child(if self.sidebar.running {
                                    format!("Thinking… · {compact_meter}")
                                } else {
                                    compact_meter
                                }),
                        )
                    })
                    .child({
                        let send_or_stop = if self.sidebar.running {
                            div()
                                .id("stop-agent-btn")
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .justify_center()
                                .size(px(28.0))
                                .rounded(theme.radius_pill())
                                .cursor_pointer()
                                .bg(theme.danger)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.stop_agent_run(cx);
                                }))
                                .child(icon_element(ICON_STOP, theme.accent_ink, 12.0))
                                .into_any_element()
                        } else {
                            div()
                                .id("run-agent-btn")
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .justify_center()
                                .size(px(28.0))
                                .rounded(theme.radius_pill())
                                .cursor_pointer()
                                .bg(theme.accent)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let prompt = this.agent_input.read(cx).text();
                                    let trimmed = prompt.trim().to_owned();
                                    if !trimmed.is_empty() {
                                        this.agent_input.update(cx, |i, cx| i.clear(cx));
                                        this.start_agent_run(trimmed, cx);
                                    }
                                }))
                                .child(icon_element(ICON_ARROW_UP, theme.accent_ink, 14.0))
                                .into_any_element()
                        };
                        if composer_expanded {
                            div()
                                .id("agent-composer-card")
                                .flex()
                                .flex_col()
                                .justify_between()
                                .h(px(composer_h))
                                .p(px(10.0))
                                .gap(px(6.0))
                                .rounded(theme.radius_lg())
                                .bg(theme.glass_pill_bg())
                                .border_1()
                                .border_color(theme.border_strong)
                                .shadow(theme.glass_pill_shadow())
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        let h = this.agent_input.read(cx).focus_handle(cx);
                                        window.focus(&h, cx);
                                    }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .child(self.agent_input.clone()),
                                        )
                                        .child(send_or_stop),
                                )
                                .when(!composer_draft.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .id("agent-composer-preview")
                                            .flex_1()
                                            .min_h_0()
                                            .overflow_y_scroll()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_secondary)
                                            .child(composer_draft),
                                    )
                                })
                                .into_any_element()
                        } else {
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .pl(px(14.0))
                                .pr(px(5.0))
                                .py(px(5.0))
                                .gap(px(8.0))
                                .rounded(theme.radius_pill())
                                .bg(theme.glass_pill_bg())
                                .border_1()
                                .border_color(theme.border_strong)
                                .shadow(theme.glass_pill_shadow())
                                .child(div().flex_1().min_w_0().child(self.agent_input.clone()))
                                .child(send_or_stop)
                                .into_any_element()
                        }
                    }),
            )
    }

    fn render_swarm_config_sheet(
        &self,
        theme: SolarTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let draft = self.sidebar.swarm_draft.clone();
        let saved_profiles = self.sidebar.swarm_store.profiles().to_vec();
        let available_harnesses: Vec<HarnessKind> = self
            .sidebar
            .all_harnesses()
            .into_iter()
            .filter(|h| match h {
                HarnessKind::ExternalCli(cli) => self
                    .sidebar
                    .detected_clis
                    .iter()
                    .any(|d| d.kind == *cli && d.is_installed()),
                HarnessKind::Swarm(_) => false,
                _ => true,
            })
            .collect();

        div()
            .id("swarm-config-drawer")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(14.0))
            .py(px(14.0))
            .gap(px(12.0))
            .bg(theme.input_bg)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(icon_element(ICON_SWARM, theme.accent, 14.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme.text_primary)
                                    .child("Multi-Agent Swarm"),
                            ),
                    )
                    .child(
                        div()
                            .id("close-swarm-sheet-btn")
                            .px(px(9.0))
                            .py(px(3.0))
                            .rounded(theme.radius_pill())
                            .cursor_pointer()
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border)
                            .text_size(px(10.5))
                            .text_color(theme.text_secondary)
                            .hover(|s| s.bg(theme.hover_bg))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar.swarm_open = false;
                                cx.notify();
                            }))
                            .child("Back to Chat"),
                    ),
            )
            // Built-in Swarm Profiles
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child("SWARM PROFILES"),
                    )
                    .children(SwarmProfileKind::all_presets().iter().enumerate().map(
                        |(idx, &preset)| {
                            let selected = draft.profile == preset;
                            let default_h = (*draft.coordinator_harness).clone();
                            div()
                                .id(("swarm-preset-row", idx))
                                .flex()
                                .flex_col()
                                .px(px(10.0))
                                .py(px(7.0))
                                .gap(px(2.0))
                                .rounded(theme.radius_md())
                                .cursor_pointer()
                                .bg(if selected {
                                    theme.accent_soft
                                } else {
                                    theme.card_bg
                                })
                                .border_1()
                                .border_color(if selected {
                                    theme.accent
                                } else {
                                    theme.border_subtle
                                })
                                .hover(|s| s.border_color(theme.border_strong))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.sidebar.swarm_draft =
                                        SwarmConfig::for_profile(preset, default_h.clone());
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(if selected {
                                            theme.accent_text
                                        } else {
                                            theme.text_primary
                                        })
                                        .child(preset.label()),
                                )
                                .child(
                                    div()
                                        .text_size(px(9.5))
                                        .text_color(theme.text_muted)
                                        .child(preset.subtitle()),
                                )
                        },
                    )),
            )
            // Hierarchy Mode
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child("HIERARCHICAL CONTROL"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .children(SwarmHierarchyMode::all().iter().enumerate().map(
                                |(idx, &mode)| {
                                    let selected = draft.hierarchy == mode;
                                    div()
                                        .id(("swarm-hierarchy-pill", idx))
                                        .flex()
                                        .flex_col()
                                        .px(px(9.0))
                                        .py(px(6.0))
                                        .rounded(theme.radius_md())
                                        .cursor_pointer()
                                        .bg(if selected {
                                            theme.accent_soft
                                        } else {
                                            theme.card_bg
                                        })
                                        .border_1()
                                        .border_color(if selected {
                                            theme.accent
                                        } else {
                                            theme.border_subtle
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.sidebar.swarm_draft.hierarchy = mode;
                                            if mode == SwarmHierarchyMode::ExecutiveManagersWorkers
                                            {
                                                this.sidebar
                                                    .swarm_draft
                                                    .require_verification_pass = true;
                                            }
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(10.5))
                                                .text_color(if selected {
                                                    theme.accent_text
                                                } else {
                                                    theme.text_primary
                                                })
                                                .child(mode.label()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(9.0))
                                                .text_color(theme.text_muted)
                                                .child(mode.short_description()),
                                        )
                                },
                            )),
                    ),
            )
            // Coordinator harness + speed
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child("COORDINATOR (DIRECTOR)"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap(px(4.0))
                            .children(available_harnesses.iter().enumerate().map(|(i, h)| {
                                let selected = *draft.coordinator_harness == *h;
                                let hc = h.clone();
                                div()
                                    .id(("swarm-coord-h", i))
                                    .px(px(7.5))
                                    .py(px(3.0))
                                    .rounded(theme.radius_pill())
                                    .cursor_pointer()
                                    .bg(if selected {
                                        theme.accent_soft
                                    } else {
                                        theme.card_bg
                                    })
                                    .border_1()
                                    .border_color(if selected {
                                        theme.accent
                                    } else {
                                        theme.border_subtle
                                    })
                                    .text_size(px(9.5))
                                    .text_color(if selected {
                                        theme.accent_text
                                    } else {
                                        theme.text_secondary
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.sidebar.swarm_draft.coordinator_harness =
                                            Box::new(hc.clone());
                                        cx.notify();
                                    }))
                                    .child(h.label())
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(4.0))
                            .children(AgentSpeedProfile::all().iter().enumerate().map(|(i, &sp)| {
                                let selected = draft.coordinator_speed == sp;
                                div()
                                    .id(("swarm-coord-speed", i))
                                    .px(px(8.0))
                                    .py(px(2.5))
                                    .rounded(theme.radius_pill())
                                    .cursor_pointer()
                                    .bg(if selected {
                                        theme.glass_pill_bg()
                                    } else {
                                        theme.surface_bg.into()
                                    })
                                    .border_1()
                                    .border_color(if selected {
                                        theme.border_strong
                                    } else {
                                        theme.border_subtle
                                    })
                                    .text_size(px(9.5))
                                    .text_color(if selected {
                                        theme.text_primary
                                    } else {
                                        theme.text_muted
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.sidebar.swarm_draft.coordinator_speed = sp;
                                        cx.notify();
                                    }))
                                    .child(sp.label())
                            })),
                    ),
            )
            // Worker harness + speed + max parallel
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child("WORKERS (SPECIALISTS)"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap(px(4.0))
                            .children(available_harnesses.iter().enumerate().map(|(i, h)| {
                                let selected = *draft.worker_harness == *h;
                                let hc = h.clone();
                                div()
                                    .id(("swarm-worker-h", i))
                                    .px(px(7.5))
                                    .py(px(3.0))
                                    .rounded(theme.radius_pill())
                                    .cursor_pointer()
                                    .bg(if selected {
                                        theme.accent_soft
                                    } else {
                                        theme.card_bg
                                    })
                                    .border_1()
                                    .border_color(if selected {
                                        theme.accent
                                    } else {
                                        theme.border_subtle
                                    })
                                    .text_size(px(9.5))
                                    .text_color(if selected {
                                        theme.accent_text
                                    } else {
                                        theme.text_secondary
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.sidebar.swarm_draft.worker_harness =
                                            Box::new(hc.clone());
                                        cx.notify();
                                    }))
                                    .child(h.label())
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(4.0))
                                    .children(AgentSpeedProfile::all().iter().enumerate().map(
                                        |(i, &sp)| {
                                            let selected = draft.worker_speed == sp;
                                            div()
                                                .id(("swarm-worker-speed", i))
                                                .px(px(8.0))
                                                .py(px(2.5))
                                                .rounded(theme.radius_pill())
                                                .cursor_pointer()
                                                .bg(if selected {
                                                    theme.glass_pill_bg()
                                                } else {
                                                    theme.surface_bg.into()
                                                })
                                                .border_1()
                                                .border_color(if selected {
                                                    theme.border_strong
                                                } else {
                                                    theme.border_subtle
                                                })
                                                .text_size(px(9.5))
                                                .text_color(if selected {
                                                    theme.text_primary
                                                } else {
                                                    theme.text_muted
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.sidebar.swarm_draft.worker_speed = sp;
                                                    cx.notify();
                                                }))
                                                .child(sp.label())
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(3.0))
                                    .child(
                                        div()
                                            .text_size(px(9.0))
                                            .text_color(theme.text_muted)
                                            .child("Parallel:"),
                                    )
                                    .children([2usize, 3, 4, 6].into_iter().map(|n| {
                                        let selected = draft.max_parallel_workers == n;
                                        div()
                                            .id(("swarm-par-n", n))
                                            .px(px(6.0))
                                            .py(px(2.0))
                                            .rounded(theme.radius_pill())
                                            .cursor_pointer()
                                            .bg(if selected {
                                                theme.accent_soft
                                            } else {
                                                theme.card_bg
                                            })
                                            .text_size(px(9.5))
                                            .text_color(if selected {
                                                theme.accent_text
                                            } else {
                                                theme.text_muted
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.sidebar.swarm_draft.max_parallel_workers = n;
                                                cx.notify();
                                            }))
                                            .child(format!("{n}"))
                                    })),
                            ),
                    ),
            )
            // Toggles: Live Browser Control & QA Critic Pass
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("swarm-toggle-browser")
                            .px(px(9.0))
                            .py(px(3.5))
                            .rounded(theme.radius_pill())
                            .cursor_pointer()
                            .bg(if draft.enable_browser_automation {
                                theme.success_soft
                            } else {
                                theme.card_bg
                            })
                            .border_1()
                            .border_color(if draft.enable_browser_automation {
                                theme.success
                            } else {
                                theme.border
                            })
                            .text_size(px(10.0))
                            .text_color(if draft.enable_browser_automation {
                                theme.success
                            } else {
                                theme.text_muted
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar.swarm_draft.enable_browser_automation =
                                    !this.sidebar.swarm_draft.enable_browser_automation;
                                cx.notify();
                            }))
                            .child(if draft.enable_browser_automation {
                                "Live Browser Control: On"
                            } else {
                                "Live Browser Control: Off"
                            }),
                    )
                    .child(
                        div()
                            .id("swarm-toggle-critic")
                            .px(px(9.0))
                            .py(px(3.5))
                            .rounded(theme.radius_pill())
                            .cursor_pointer()
                            .bg(if draft.require_verification_pass {
                                theme.accent_soft
                            } else {
                                theme.card_bg
                            })
                            .border_1()
                            .border_color(if draft.require_verification_pass {
                                theme.accent
                            } else {
                                theme.border
                            })
                            .text_size(px(10.0))
                            .text_color(if draft.require_verification_pass {
                                theme.accent_text
                            } else {
                                theme.text_muted
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar.swarm_draft.require_verification_pass =
                                    !this.sidebar.swarm_draft.require_verification_pass;
                                cx.notify();
                            }))
                            .child(if draft.require_verification_pass {
                                "QA Critic Pass: On"
                            } else {
                                "QA Critic Pass: Off"
                            }),
                    ),
            )
            // Clickable Hierarchy Roster Preview
            .child(
                div()
                    .flex()
                    .flex_col()
                    .p(px(9.0))
                    .gap(px(4.0))
                    .rounded(theme.radius_md())
                    .bg(theme.card_bg)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .text_size(px(9.5))
                            .text_color(theme.text_muted)
                            .child("HIERARCHY ROSTER (click roles to toggle)"),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.text_primary)
                            .child(format!(
                                "Director · {}",
                                draft.coordinator_harness.label()
                            )),
                    )
                    .when(draft.needs_critic_pass(), |el| {
                        el.child(
                            div()
                                .pl(px(12.0))
                                .text_size(px(10.0))
                                .text_color(theme.accent_text)
                                .child(if draft.hierarchy == SwarmHierarchyMode::ParallelDebate {
                                    "└ Judge & Cross-Examiner"
                                } else {
                                    "└ Lead QA & Critic"
                                }),
                        )
                    })
                    .children(draft.workers.iter().enumerate().map(|(w_idx, w)| {
                        let enabled = w.enabled;
                        let badge = if w.browser_access && draft.enable_browser_automation {
                            " [Browser]"
                        } else {
                            ""
                        };
                        div()
                            .id(("swarm-role-toggle", w_idx))
                            .pl(px(20.0))
                            .py(px(2.0))
                            .rounded(theme.radius_sm())
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.hover_bg))
                            .text_size(px(10.0))
                            .text_color(if enabled {
                                theme.text_secondary
                            } else {
                                theme.text_muted
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(role) = this.sidebar.swarm_draft.workers.get_mut(w_idx)
                                {
                                    role.enabled = !role.enabled;
                                }
                                cx.notify();
                            }))
                            .child(format!(
                                "{} {}{}",
                                if enabled { "●" } else { "○" },
                                w.name,
                                badge
                            ))
                    })),
            )
            // Primary CTAs
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("launch-swarm-session-btn")
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .py(px(7.0))
                            .rounded(theme.radius_pill())
                            .cursor_pointer()
                            .bg(theme.accent)
                            .text_size(px(11.0))
                            .text_color(theme.accent_ink)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let cfg = this.sidebar.swarm_draft.clone();
                                this.spawn_agent_session(HarnessKind::Swarm(cfg), window, cx);
                            }))
                            .child("Launch Swarm Session"),
                    )
                    .child(
                        div()
                            .id("save-swarm-profile-btn")
                            .px(px(12.0))
                            .py(px(7.0))
                            .rounded(theme.radius_pill())
                            .cursor_pointer()
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border_strong)
                            .text_size(px(10.5))
                            .text_color(theme.text_primary)
                            .hover(|s| s.bg(theme.hover_bg))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let mut cfg = this.sidebar.swarm_draft.clone();
                                cfg.name = format!("{} (Saved)", cfg.profile.label());
                                this.sidebar.swarm_store.add(cfg);
                                cx.notify();
                            }))
                            .child("Save Profile"),
                    ),
            )
            // Saved custom swarm profiles
            .when(!saved_profiles.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(9.5))
                                .text_color(theme.text_muted)
                                .child("SAVED PROFILES"),
                        )
                        .children(saved_profiles.into_iter().enumerate().map(|(idx, prof)| {
                            let id = prof.id;
                            let load_cfg = prof.clone();
                            div()
                                .id(("saved-swarm-row", idx))
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .px(px(9.0))
                                .py(px(5.0))
                                .rounded(theme.radius_sm())
                                .bg(theme.card_bg)
                                .border_1()
                                .border_color(theme.border_subtle)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.hover_bg))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.sidebar.swarm_draft = load_cfg.clone();
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(theme.text_primary)
                                        .child(format!(
                                            "{} · {}w",
                                            prof.name,
                                            prof.enabled_workers().len()
                                        )),
                                )
                                .child(
                                    div()
                                        .id(("del-swarm-prof", idx))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .size(px(18.0))
                                        .rounded_full()
                                        .hover(|s| s.bg(theme.danger_soft))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.sidebar.swarm_store.remove(id);
                                            cx.notify();
                                        }))
                                        .child(icon_element(ICON_CLOSE, theme.text_muted, 9.5)),
                                )
                        })),
                )
            })
    }
}

/// Authored 16×16 stroke icons, one weight (1.4) across the entire chrome.
const ICON_PLUS: &[&str] = &["M8 3.6v8.8M3.6 8h8.8"];
const ICON_CLOSE: &[&str] = &["M4.5 4.5l7 7M11.5 4.5l-7 7"];
const ICON_WIN_MIN: &[&str] = &["M3.5 8.5h9"];
const ICON_WIN_MAX: &[&str] = &["M4 4h8v8H4z"];
const ICON_WIN_RESTORE: &[&str] = &["M3.5 5.5h7v7h-7z", "M5.5 5.5V3.5h7v7h-2"];
const ICON_BACK: &[&str] = &["M9.75 3.75L5.5 8l4.25 4.25"];
const ICON_FORWARD: &[&str] = &["M6.25 3.75L10.5 8l-4.25 4.25"];
const ICON_RELOAD: &[&str] = &["M13 8a5 5 0 1 1-1.6-3.68", "M12.6 2.6v3h-3"];
const ICON_HOME: &[&str] = &["M3 7.6L8 3.4l5 4.2", "M4.6 6.6V12h6.8V6.6"];
const ICON_MOON: &[&str] = &["M13.2 9.6A5.6 5.6 0 1 1 6.4 2.8a4.6 4.6 0 0 0 6.8 6.8z"];
const ICON_SUN: &[&str] = &[
    "M8 5.4A2.6 2.6 0 1 0 8 10.6A2.6 2.6 0 1 0 8 5.4",
    "M8 1.6v1.4M8 13v1.4M1.6 8h1.4M13 8h1.4M3.5 3.5l1 1M11.5 11.5l1 1M12.5 3.5l-1 1M4.5 11.5l-1 1",
];
const ICON_HIBERNATE: &[&str] = &["M2.5 5.5h11M4.5 8.5h7M6.5 11.5h3"];
const ICON_AGENT: &[&str] = &["M8 2.4l1.25 3.35L12.6 7l-3.35 1.25L8 11.6L6.75 8.25L3.4 7l3.35-1.25z"];
const ICON_STAR: &[&str] = &["M8 2.5l1.65 3.35 3.7.54-2.68 2.61.63 3.68L8 10.95 4.7 12.68l.63-3.68L2.65 6.39l3.7-.54z"];
const ICON_BOOKMARKS: &[&str] = &["M4.2 2.8h7.6v10.4L8 10.6l-3.8 2.6z"];
const ICON_DOWNLOAD: &[&str] = &["M8 2.8v7.4M5 7.4L8 10.4l3-3", "M3.2 12.8h9.6"];
const ICON_SEARCH: &[&str] = &["M7.2 3.2a4 4 0 1 0 0 8 4 4 0 1 0 0-8", "M10.2 10.2l2.8 2.8"];
const ICON_LOCK: &[&str] = &[
    "M4.5 7.2h7v5.2h-7z",
    "M5.8 7.2V5.4a2.2 2.2 0 1 1 4.4 0v1.8",
];
const ICON_SLIDERS: &[&str] = &[
    "M3 5h10M3 11h10",
    "M6.2 3.4v3.2M9.8 9.4v3.2",
];
const ICON_CHEVRON_UP: &[&str] = &["M4.25 9.75L8 6l3.75 3.75"];
const ICON_CHEVRON_DOWN: &[&str] = &["M4.25 6.25L8 10l3.75-3.75"];
const ICON_DETACH: &[&str] = &["M9.2 3.2h3.6v3.6M12.6 3.4L7.4 8.6", "M11.6 9.4v2.8H3.8V4.4h2.8"];
const ICON_ARROW_UP: &[&str] = &["M8 12.2V3.8M4.5 7.2L8 3.8l3.5 3.4"];
const ICON_STOP: &[&str] = &["M4.6 4.6h6.8v6.8H4.6z"];
const ICON_KEY: &[&str] = &[
    "M6.2 6.8a2.8 2.8 0 1 0 0 5.6 2.8 2.8 0 1 0 0-5.6",
    "M8.4 7.6L13 3m-2.2 2.2L12.4 6.8M11.6 3.8l1.6 1.6",
];
const ICON_SWARM: &[&str] = &[
    "M8 2.2a1.6 1.6 0 1 0 0 3.2 1.6 1.6 0 1 0 0-3.2",
    "M3.4 10.6a1.5 1.5 0 1 0 0 3 1.5 1.5 0 1 0 0-3",
    "M8 10.6a1.5 1.5 0 1 0 0 3 1.5 1.5 0 1 0 0-3",
    "M12.6 10.6a1.5 1.5 0 1 0 0 3 1.5 1.5 0 1 0 0-3",
    "M8 5.4v5.2M8 7.8H3.4v2.8M8 7.8h4.6v2.8",
];
const ICON_THUMB_UP: &[&str] = &[
    "M5.2 7.2V13H3V7.2h2.2",
    "M5.2 7.2l2.6-4.4a1.2 1.2 0 0 1 1.7.9V6.8h3a1.3 1.3 0 0 1 1.3 1.6l-.8 3.6a1.3 1.3 0 0 1-1.3 1H5.2",
];
const ICON_THUMB_DOWN: &[&str] = &[
    "M5.2 8.8V3H3v5.8h2.2",
    "M5.2 8.8l2.6 4.4a1.2 1.2 0 0 0 1.7-.9V9.2h3a1.3 1.3 0 0 0 1.3-1.6l-.8-3.6a1.3 1.3 0 0 0-1.3-1H5.2",
];
const ICON_COPY: &[&str] = &["M5.5 5.5h7v7.5h-7z", "M3.5 10.5V3.5h7"];
const ICON_CHECK: &[&str] = &["M3.5 8.5l3 3 6-6.5"];
const ICON_REUSE: &[&str] = &["M3.5 7.5h7a2.5 2.5 0 0 1 0 5H9", "M6 5L3.5 7.5 6 10"];
const ICON_PIN: &[&str] = &[
    "M5.5 2.8h5l-.8 4.4 2 2.2H4.3l2-2.2z",
    "M8 9.4v4.2",
];
const ICON_VOLUME: &[&str] = &[
    "M3 6.2h2.4l3.2-2.7v9L5.4 9.8H3z",
    "M10.8 5.8a3.2 3.2 0 0 1 0 4.4",
    "M12.4 4.1a5.4 5.4 0 0 1 0 7.8",
];
const ICON_VOLUME_OFF: &[&str] = &[
    "M3 6.2h2.4l3.2-2.7v9L5.4 9.8H3z",
    "M10.8 6l3.2 4M14 6l-3.2 4",
];
const ICON_FOLDER_PLUS: &[&str] = &[
    "M2.6 4.4h4l1.3 1.5h5.5v6.5H2.6z",
    "M8 7.6v3.2M6.4 9.2h3.2",
];

fn tab_menu_sep(theme: SolarTheme) -> impl IntoElement {
    div()
        .h(px(1.0))
        .mx(px(10.0))
        .my(px(4.0))
        .bg(theme.border_subtle)
}

#[allow(clippy::too_many_arguments)]
fn tab_menu_item(
    id: &'static str,
    icon: &'static [&'static str],
    label: &'static str,
    enabled: bool,
    danger: bool,
    theme: SolarTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let text_color = if !enabled {
        theme.text_muted
    } else if danger {
        theme.danger
    } else {
        theme.text_primary
    };
    let icon_color = if !enabled {
        theme.text_muted
    } else if danger {
        theme.danger
    } else {
        theme.text_secondary
    };
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .h(px(28.0))
        .mx(px(6.0))
        .px(px(8.0))
        .gap(px(8.0))
        .rounded(theme.radius_sm())
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(move |s| {
                    s.bg(if danger {
                        theme.danger_soft
                    } else {
                        theme.hover_bg
                    })
                })
                .on_click(on_click)
        })
        .child(icon_element(icon, icon_color, 13.0))
        .child(
            div()
                .truncate()
                .text_size(px(12.0))
                .text_color(text_color)
                .child(label),
        )
}

/// Restores `chrome_glass` corner spandrels and the continuous 1px rounded hairline border
/// over GPUI's rectangular `NativeView` cutout using exact Metal SDF geometry (zero pointer capture).
#[cfg(target_os = "macos")]
fn render_native_viewport_corner_mask(theme: SolarTheme) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let b = px(1.0);
            let r_out = theme.radius_xl();
            let r_in = r_out - b;
            let inner = Bounds {
                origin: point(bounds.origin.x + b, bounds.origin.y + b),
                size: size(
                    (bounds.size.width - b * 2.0).max(px(0.0)),
                    (bounds.size.height - b * 2.0).max(px(0.0)),
                ),
            };
            let k = px(20.0);
            window.with_content_mask(Some(ContentMask { bounds: inner }), |window| {
                window.paint_quad(PaintQuad {
                    bounds: Bounds {
                        origin: point(inner.origin.x - k, inner.origin.y - k),
                        size: size(inner.size.width + k * 2.0, inner.size.height + k * 2.0),
                    },
                    corner_radii: Corners::all(r_in + k),
                    background: Hsla::transparent_black().into(),
                    border_widths: Edges::all(k),
                    border_color: theme.chrome_glass,
                    border_style: BorderStyle::Solid,
                });
            });
            window.paint_quad(PaintQuad {
                bounds,
                corner_radii: Corners::all(r_out),
                background: Hsla::transparent_black().into(),
                border_widths: Edges::all(b),
                border_color: theme.border,
                border_style: BorderStyle::Solid,
            });
        },
    )
    .absolute()
    .inset_0()
}

fn icon_svg(paths: &[&str], size: f32) -> String {
    let strokes: String = paths
        .iter()
        .map(|d| {
            format!(
                r##"<path d="{d}" stroke="#FFFFFF" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"##
            )
        })
        .collect();
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" width="{size}" height="{size}">{strokes}</svg>"#
    )
}

fn icon_element(paths: &[&str], tint: Hsla, size: f32) -> impl IntoElement {
    svg()
        .size(px(size))
        .text_color(tint)
        .data(icon_svg(paths, size).as_bytes())
}

/// Quiet chrome button: circular glass hover affordance, icon instead of glyph.
fn icon_btn(
    id: impl Into<gpui::ElementId>,
    paths: &'static [&'static str],
    theme: SolarTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    icon_btn_tinted(id, paths, theme.control_tint(), theme, on_click)
}

fn icon_btn_tinted(
    id: impl Into<gpui::ElementId>,
    paths: &'static [&'static str],
    tint: Hsla,
    theme: SolarTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .size(px(26.0))
        .rounded(theme.radius_pill())
        .cursor_pointer()
        .hover(move |s| s.bg(theme.hover_bg))
        .on_click(on_click)
        .child(icon_element(paths, tint, 14.5))
}

fn nav_btn(
    id: &'static str,
    paths: &'static [&'static str],
    theme: SolarTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    icon_btn(id, paths, theme, on_click)
}

fn agent_toggle_btn(
    theme: SolarTheme,
    open: bool,
    running: bool,
    cx: &mut Context<SolarBrowser>,
) -> impl IntoElement {
    let mut btn = div()
        .id("sidebar-toggle-btn")
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .h(px(28.0))
        .px(px(11.0))
        .rounded(theme.radius_pill())
        .cursor_pointer()
        .text_size(px(11.5))
        .on_click(cx.listener(|this, _, _, cx| {
            this.sidebar.open = !this.sidebar.open;
            cx.notify();
        }));

    btn = if open {
        btn.bg(theme.accent_soft)
            .border_1()
            .border_color(theme.accent)
            .text_color(theme.accent_text)
            .shadow(theme.glass_pill_shadow())
            .hover(|s| s.bg(theme.accent).text_color(theme.accent_ink))
    } else {
        btn.bg(theme.glass_pill_bg())
            .border_1()
            .border_color(theme.border)
            .text_color(theme.text_secondary)
            .hover(|s| s.bg(theme.hover_bg).text_color(theme.text_primary))
    };

    btn.child(icon_element(
        ICON_AGENT,
        if open {
            theme.accent
        } else {
            theme.control_tint()
        },
        13.0,
    ))
    .child(if running { "Running" } else { "Agents" })
}

fn parse_autofill_eval(
    eval_res: &Result<serde_json::Value, solar_engine::EngineError>,
) -> (bool, bool) {
    let Ok(serde_json::Value::String(raw)) = eval_res else {
        return (false, false);
    };
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(raw) else {
        return (false, false);
    };
    (
        parsed
            .get("filledUser")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        parsed
            .get("filledPass")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
    )
}

fn render_linux_window_controls(theme: SolarTheme, window: &Window) -> impl IntoElement {
    let controls = window.window_controls();
    let maximized = window.is_maximized();
    let icon_color = theme.control_tint();

    div()
        .flex()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap(px(2.0))
        .px(px(4.0))
        .py(px(2.0))
        .rounded(theme.radius_pill())
        .bg(theme.input_bg)
        .border_1()
        .border_color(theme.border_subtle)
        .when(controls.minimize, |el| {
            el.child(
                div()
                    .id("linux-win-min-btn")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(24.0))
                    .rounded(theme.radius_pill())
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.hover_bg))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, window, _| {
                        window.minimize_window();
                    })
                    .child(icon_element(ICON_WIN_MIN, icon_color, 13.0)),
            )
        })
        .when(controls.maximize, |el| {
            el.child(
                div()
                    .id("linux-win-max-btn")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(24.0))
                    .rounded(theme.radius_pill())
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.hover_bg))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, window, _| {
                        window.zoom_window();
                    })
                    .child(icon_element(
                        if maximized {
                            ICON_WIN_RESTORE
                        } else {
                            ICON_WIN_MAX
                        },
                        icon_color,
                        12.0,
                    )),
            )
        })
        .child(
            div()
                .id("linux-win-close-btn")
                .flex()
                .items_center()
                .justify_center()
                .size(px(24.0))
                .rounded(theme.radius_pill())
                .cursor_pointer()
                .hover(|s| s.bg(rgba(0xe5484d40)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, window, cx| {
                    if cx.windows().len() <= 1 {
                        cx.quit();
                    } else {
                        window.remove_window();
                    }
                })
                .child(icon_element(ICON_CLOSE, icon_color, 12.5)),
        )
}

fn render_linux_resize_handles() -> Vec<gpui::AnyElement> {
    use gpui::ResizeEdge;

    let edge_strip = |id: &'static str, edge: ResizeEdge, cursor: CursorStyle| {
        div()
            .id(id)
            .absolute()
            .cursor(cursor)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                window.start_window_resize(edge);
            })
    };

    vec![
        // 4 straight edges
        edge_strip("win-resize-top", ResizeEdge::Top, CursorStyle::ResizeUpDown)
            .top_0()
            .left(px(10.0))
            .right(px(10.0))
            .h(px(5.0))
            .into_any_element(),
        edge_strip(
            "win-resize-bottom",
            ResizeEdge::Bottom,
            CursorStyle::ResizeUpDown,
        )
        .bottom_0()
        .left(px(10.0))
        .right(px(10.0))
        .h(px(5.0))
        .into_any_element(),
        edge_strip(
            "win-resize-left",
            ResizeEdge::Left,
            CursorStyle::ResizeLeftRight,
        )
        .left_0()
        .top(px(10.0))
        .bottom(px(10.0))
        .w(px(5.0))
        .into_any_element(),
        edge_strip(
            "win-resize-right",
            ResizeEdge::Right,
            CursorStyle::ResizeLeftRight,
        )
        .right_0()
        .top(px(10.0))
        .bottom(px(10.0))
        .w(px(5.0))
        .into_any_element(),
        // 4 corners
        edge_strip(
            "win-resize-tl",
            ResizeEdge::TopLeft,
            CursorStyle::ResizeUpLeftDownRight,
        )
        .top_0()
        .left_0()
        .size(px(10.0))
        .into_any_element(),
        edge_strip(
            "win-resize-tr",
            ResizeEdge::TopRight,
            CursorStyle::ResizeUpRightDownLeft,
        )
        .top_0()
        .right_0()
        .size(px(10.0))
        .into_any_element(),
        edge_strip(
            "win-resize-bl",
            ResizeEdge::BottomLeft,
            CursorStyle::ResizeUpRightDownLeft,
        )
        .bottom_0()
        .left_0()
        .size(px(10.0))
        .into_any_element(),
        edge_strip(
            "win-resize-br",
            ResizeEdge::BottomRight,
            CursorStyle::ResizeUpLeftDownRight,
        )
        .bottom_0()
        .right_0()
        .size(px(10.0))
        .into_any_element(),
    ]
}

#[cfg(target_os = "linux")]
fn linux_ui_font_family(window: &Window) -> Option<&'static str> {
    static FONT: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    FONT.get_or_init(|| {
        if let Ok(out) = std::process::Command::new("fc-match")
            .args(["--format=%{family}", "sans-serif"])
            .output()
            && out.status.success()
        {
            let raw = String::from_utf8_lossy(&out.stdout);
            if let Some(fam) = raw.split(',').next().map(str::trim).filter(|s| !s.is_empty()) {
                return Some(fam.to_owned());
            }
        }
        let installed = window.text_system().all_font_names();
        for preferred in [
            "Inter",
            "Cantarell",
            "Adwaita Sans",
            "Noto Sans",
            "DejaVu Sans",
            "Liberation Sans",
            "Ubuntu",
            "Roboto",
            "IBM Plex Sans",
        ] {
            if installed.iter().any(|f| f == preferred) {
                return Some(preferred.to_owned());
            }
        }
        installed.into_iter().next()
    })
    .as_deref()
}

#[cfg(not(target_os = "linux"))]
fn linux_ui_font_family(_window: &Window) -> Option<&'static str> {
    None
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
fn cef_modifiers_from_gpui(mods: &gpui::Modifiers) -> u32 {
    // CEF event flags (cef_event_flags_t): SHIFT=1<<1, CONTROL=1<<2, ALT=1<<3, COMMAND=1<<7
    let mut out = 0u32;
    if mods.shift {
        out |= 1 << 1;
    }
    if mods.control {
        out |= 1 << 2;
    }
    if mods.alt {
        out |= 1 << 3;
    }
    if mods.platform {
        out |= 1 << 7;
    }
    out
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
fn windows_vk_from_key(key: &str) -> i32 {
    match key.to_ascii_lowercase().as_str() {
        "backspace" => 0x08,
        "tab" => 0x09,
        "enter" | "return" => 0x0D,
        "escape" => 0x1B,
        "space" => 0x20,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "end" => 0x23,
        "home" => 0x24,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "delete" => 0x2E,
        s if s.len() == 1 => {
            let b = s.as_bytes()[0];
            if b.is_ascii_alphanumeric() {
                b.to_ascii_uppercase() as i32
            } else {
                0
            }
        }
        _ => 0,
    }
}

#[cfg(target_os = "macos")]
fn reserve_solar_actions(nv: &NativeView) {
    nv.reserve_action::<FocusOmnibox>();
    nv.reserve_action::<NewTab>();
    nv.reserve_action::<CloseTab>();
    nv.reserve_action::<ReopenClosedTab>();
    nv.reserve_action::<ClearBrowsingData>();
    nv.reserve_action::<NextTab>();
    nv.reserve_action::<PrevTab>();
    nv.reserve_action::<DetachActiveTab>();
    nv.reserve_action::<SwitchTab1>();
    nv.reserve_action::<SwitchTab2>();
    nv.reserve_action::<SwitchTab3>();
    nv.reserve_action::<SwitchTab4>();
    nv.reserve_action::<SwitchTab5>();
    nv.reserve_action::<SwitchTab6>();
    nv.reserve_action::<SwitchTab7>();
    nv.reserve_action::<SwitchTab8>();
    nv.reserve_action::<SwitchTab9>();
    nv.reserve_action::<ReloadTab>();
    nv.reserve_action::<HardReloadTab>();
    nv.reserve_action::<PrintPage>();
    nv.reserve_action::<ZoomIn>();
    nv.reserve_action::<ZoomOut>();
    nv.reserve_action::<ZoomReset>();
    nv.reserve_action::<NavigateBack>();
    nv.reserve_action::<NavigateForward>();
    nv.reserve_action::<FindInPage>();
    nv.reserve_action::<FindNext>();
    nv.reserve_action::<FindPrevious>();
    nv.reserve_action::<BookmarkActiveTab>();
    nv.reserve_action::<ToggleBookmarksBar>();
    nv.reserve_action::<ToggleDevTools>();
    nv.reserve_action::<ToggleDownloads>();
    nv.reserve_action::<TogglePasswords>();
    nv.reserve_action::<ToggleProfiles>();
    nv.reserve_action::<TouchIdAutofill>();
    nv.reserve_action::<ToggleSidebar>();
    nv.reserve_action::<ToggleTheme>();
    nv.reserve_action::<QuitApp>();
}

impl Focusable for SolarBrowser {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SolarBrowser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !cx.has_active_drag() {
            if self.tab_drop_hint.is_some() {
                self.tab_drop_hint = None;
            }
            if self.pane_resize_dragging || self.pane_resize_anchor.is_some() {
                let was_dragging = self.pane_resize_dragging;
                self.pane_resize_dragging = false;
                self.pane_resize_anchor = None;
                if was_dragging {
                    self.persist_session();
                }
            }
        }
        let theme = self.theme();
        let (win_w, win_h, vp_w, vp_h, _vp_top) = self.current_layout_bounds(window);
        let show_sidebar = self.sidebar.open && !self.page_fullscreen;
        let show_bookmarks = self.bookmarks.bar_visible && !self.page_fullscreen;
        let show_chrome = !self.page_fullscreen;

        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .when_some(linux_ui_font_family(window), |el, fam| el.font_family(fam))
            .bg(theme.chrome_glass)
            .text_color(theme.text_primary)
            .key_context("SolarBrowser")
            .track_focus(&self.focus_handle(cx))
            .on_drag_move(cx.listener(Self::on_pane_resize_drag_move))
            .on_action(cx.listener(Self::action_focus_omnibox))
            .on_action(cx.listener(Self::action_new_tab))
            .on_action(cx.listener(Self::action_close_tab))
            .on_action(cx.listener(Self::action_reopen_closed_tab))
            .on_action(cx.listener(Self::action_clear_browsing_data))
            .on_action(cx.listener(Self::action_next_tab))
            .on_action(cx.listener(Self::action_prev_tab))
            .on_action(cx.listener(Self::action_detach_tab))
            .on_action(cx.listener(Self::action_switch_tab_1))
            .on_action(cx.listener(Self::action_switch_tab_2))
            .on_action(cx.listener(Self::action_switch_tab_3))
            .on_action(cx.listener(Self::action_switch_tab_4))
            .on_action(cx.listener(Self::action_switch_tab_5))
            .on_action(cx.listener(Self::action_switch_tab_6))
            .on_action(cx.listener(Self::action_switch_tab_7))
            .on_action(cx.listener(Self::action_switch_tab_8))
            .on_action(cx.listener(Self::action_switch_tab_9))
            .on_action(cx.listener(Self::action_reload))
            .on_action(cx.listener(Self::action_hard_reload))
            .on_action(cx.listener(Self::action_print))
            .on_action(cx.listener(Self::action_zoom_in))
            .on_action(cx.listener(Self::action_zoom_out))
            .on_action(cx.listener(Self::action_zoom_reset))
            .on_action(cx.listener(Self::action_back))
            .on_action(cx.listener(Self::action_forward))
            .on_action(cx.listener(Self::action_find_in_page))
            .on_action(cx.listener(Self::action_find_next))
            .on_action(cx.listener(Self::action_find_previous))
            .on_action(cx.listener(Self::action_bookmark_active))
            .on_action(cx.listener(Self::action_toggle_bookmarks_bar))
            .on_action(cx.listener(Self::action_toggle_downloads))
            .on_action(cx.listener(Self::action_toggle_passwords))
            .on_action(cx.listener(Self::action_toggle_profiles))
            .on_action(cx.listener(Self::action_touch_id_autofill))
            .on_action(cx.listener(Self::action_toggle_sidebar))
            .on_action(cx.listener(Self::action_toggle_devtools))
            .on_action(cx.listener(Self::action_toggle_theme))
            .on_action(cx.listener(Self::action_quit))
            .when(show_chrome, |el| el.child(self.render_tab_bar(theme, window, cx)))
            .when(show_chrome, |el| {
                el.child(self.render_toolbar(theme, window, cx))
            })
            .when(show_bookmarks, |el| {
                el.child(self.render_bookmarks_bar(theme, cx))
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .when(show_chrome, |el| {
                        if show_sidebar {
                            el.px(px(8.0)).pb(px(8.0))
                        } else {
                            el.px(px(8.0)).pb(px(8.0)).gap(px(8.0))
                        }
                    })
                    .overflow_hidden()
                    .child(self.render_viewport(theme, vp_w, vp_h, cx))
                    .when(show_sidebar, |el| {
                        el.child(self.render_agent_sidebar_splitter(theme, cx))
                            .child(self.render_agent_sidebar(theme, win_w, win_h, cx))
                    }),
            )
            .when(self.tab_context_menu.is_some(), |el| {
                el.child(self.render_tab_context_menu(theme, window, cx))
            })
            .when(
                cfg!(target_os = "linux")
                    && matches!(window.window_decorations(), gpui::Decorations::Client { .. })
                    && !window.is_maximized(),
                |el| el.children(render_linux_resize_handles()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pane_layout_clamps_and_resets_all_panes() {
        let mut layout = PaneLayoutState::default();
        let origin = point(px(500.0), px(300.0));

        // Sidebar widens when dragged left (dx < 0) and clamps so viewport keeps >= 320px.
        let sidebar_anchor = PaneResizeAnchor {
            kind: PaneResizeKind::AgentSidebarWidth,
            start_mouse: origin,
            start_width: 400.0,
            start_height: 0.0,
        };
        assert!(layout.apply_drag(sidebar_anchor, point(px(300.0), px(300.0)), 1000.0, 800.0, 580.0, 700.0));
        assert_eq!(layout.agent_sidebar_width, 600.0);
        // Dragging further left hits max_w = 1000 - 320 = 680.
        layout.apply_drag(sidebar_anchor, point(px(100.0), px(300.0)), 1000.0, 800.0, 580.0, 700.0);
        assert_eq!(layout.agent_sidebar_width, 680.0);
        // Dragging far right hits min 260.
        layout.apply_drag(sidebar_anchor, point(px(900.0), px(300.0)), 1000.0, 800.0, 580.0, 700.0);
        assert_eq!(layout.agent_sidebar_width, 260.0);

        // Composer grows when dragged up (dy < 0) and clamps to window height cap.
        let composer_anchor = PaneResizeAnchor {
            kind: PaneResizeKind::AgentComposerHeight,
            start_mouse: origin,
            start_width: 0.0,
            start_height: 40.0,
        };
        assert!(layout.apply_drag(composer_anchor, point(px(500.0), px(180.0)), 1200.0, 900.0, 780.0, 800.0));
        assert_eq!(layout.agent_composer_height, 160.0);

        // Model dropdown grows downward (dy > 0) and pins height.
        let model_anchor = PaneResizeAnchor {
            kind: PaneResizeKind::ModelDropdownHeight,
            start_mouse: origin,
            start_width: 0.0,
            start_height: 220.0,
        };
        assert!(layout.apply_drag(model_anchor, point(px(500.0), px(420.0)), 1200.0, 900.0, 780.0, 800.0));
        assert!(layout.model_dropdown_height_pinned);
        assert_eq!(layout.model_dropdown_height, 340.0);

        // Passwords bottom-left corner resizes width (left = wider) and height (down = taller).
        let pw_anchor = PaneResizeAnchor {
            kind: PaneResizeKind::PasswordsCorner,
            start_mouse: origin,
            start_width: 360.0,
            start_height: 400.0,
        };
        assert!(layout.apply_drag(pw_anchor, point(px(380.0), px(450.0)), 1400.0, 900.0, 960.0, 800.0));
        assert!(layout.passwords_height_pinned);
        assert_eq!(layout.passwords_width, 480.0);
        assert_eq!(layout.passwords_height, 550.0);

        // Downloads corner resizes width and height independently.
        let dl_anchor = PaneResizeAnchor {
            kind: PaneResizeKind::DownloadsCorner,
            start_mouse: origin,
            start_width: 340.0,
            start_height: 300.0,
        };
        assert!(layout.apply_drag(dl_anchor, point(px(400.0), px(420.0)), 1400.0, 900.0, 960.0, 800.0));
        assert!(layout.downloads_height_pinned);
        assert_eq!(layout.downloads_width, 440.0);
        assert_eq!(layout.downloads_height, 420.0);

        // Find bar (right-anchored) widens left; permission prompt (left-anchored) widens right.
        let find_anchor = PaneResizeAnchor {
            kind: PaneResizeKind::FindBarWidth,
            start_mouse: origin,
            start_width: 336.0,
            start_height: 0.0,
        };
        assert!(layout.apply_drag(find_anchor, point(px(436.0), px(300.0)), 1400.0, 900.0, 960.0, 800.0));
        assert_eq!(layout.find_bar_width, 400.0);

        let perm_anchor = PaneResizeAnchor {
            kind: PaneResizeKind::PermissionWidth,
            start_mouse: origin,
            start_width: 300.0,
            start_height: 0.0,
        };
        assert!(layout.apply_drag(perm_anchor, point(px(620.0), px(300.0)), 1400.0, 900.0, 960.0, 800.0));
        assert_eq!(layout.permission_width, 420.0);

        let login_anchor = PaneResizeAnchor {
            kind: PaneResizeKind::LoginBannerWidth,
            start_mouse: origin,
            start_width: 340.0,
            start_height: 0.0,
        };
        assert!(layout.apply_drag(login_anchor, point(px(400.0), px(300.0)), 1400.0, 900.0, 960.0, 800.0));
        assert_eq!(layout.login_banner_width, 440.0);

        let prof_anchor = PaneResizeAnchor {
            kind: PaneResizeKind::ProfilesCorner,
            start_mouse: origin,
            start_width: 380.0,
            start_height: 500.0,
        };
        assert!(layout.apply_drag(prof_anchor, point(px(420.0), px(420.0)), 1400.0, 900.0, 960.0, 800.0));
        assert!(layout.profiles_height_pinned);
        assert_eq!(layout.profiles_width, 460.0);
        assert_eq!(layout.profiles_height, 620.0);

        // Round-trip SavedPaneSizes preserves customized values.
        let saved = layout.to_saved();
        let reloaded = PaneLayoutState::from_saved(&saved);
        assert_eq!(reloaded.passwords_width, 480.0);
        assert!(reloaded.passwords_height_pinned);
        assert_eq!(reloaded.downloads_height, 420.0);
        assert!(reloaded.downloads_height_pinned);
        assert_eq!(reloaded.model_dropdown_height, 340.0);
        assert!(reloaded.model_dropdown_height_pinned);
        assert_eq!(reloaded.find_bar_width, 400.0);
        assert_eq!(reloaded.permission_width, 420.0);
        assert_eq!(reloaded.login_banner_width, 440.0);
        assert_eq!(reloaded.profiles_width, 460.0);
        assert_eq!(reloaded.profiles_height, 620.0);
        assert!(reloaded.profiles_height_pinned);

        // Double-click resets restore defaults and clear pinned flags.
        layout.reset(PaneResizeKind::AgentSidebarWidth);
        layout.reset(PaneResizeKind::AgentComposerHeight);
        layout.reset(PaneResizeKind::ModelDropdownHeight);
        layout.reset(PaneResizeKind::PasswordsCorner);
        layout.reset(PaneResizeKind::DownloadsCorner);
        layout.reset(PaneResizeKind::FindBarWidth);
        layout.reset(PaneResizeKind::PermissionWidth);
        layout.reset(PaneResizeKind::LoginBannerWidth);
        layout.reset(PaneResizeKind::ProfilesCorner);
        assert_eq!(layout.agent_sidebar_width, DEFAULT_AGENT_SIDEBAR_WIDTH);
        assert_eq!(layout.agent_composer_height, DEFAULT_AGENT_COMPOSER_HEIGHT);
        assert_eq!(layout.model_dropdown_height, DEFAULT_MODEL_DROPDOWN_HEIGHT);
        assert!(!layout.model_dropdown_height_pinned);
        assert_eq!(layout.passwords_width, DEFAULT_PASSWORDS_WIDTH);
        assert!(!layout.passwords_height_pinned);
        assert_eq!(layout.downloads_width, DEFAULT_DOWNLOADS_WIDTH);
        assert!(!layout.downloads_height_pinned);
        assert_eq!(layout.find_bar_width, DEFAULT_FIND_BAR_WIDTH);
        assert_eq!(layout.permission_width, DEFAULT_PERMISSION_WIDTH);
        assert_eq!(layout.login_banner_width, DEFAULT_LOGIN_BANNER_WIDTH);
        assert_eq!(layout.profiles_width, DEFAULT_PROFILES_WIDTH);
        assert_eq!(layout.profiles_height, DEFAULT_PROFILES_HEIGHT);
        assert!(!layout.profiles_height_pinned);
    }
}
