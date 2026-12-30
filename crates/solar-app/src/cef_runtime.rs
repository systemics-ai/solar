use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
use std::cell::Cell;
#[cfg(target_os = "macos")]
use std::ffi::{CStr, c_char, c_void};
#[cfg(target_os = "macos")]
use std::net::TcpListener;
#[cfg(target_os = "macos")]
use std::ptr::NonNull;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, AtomicUsize};

#[cfg(not(target_os = "macos"))]
use std::net::TcpListener;
#[cfg(any(target_os = "windows", target_os = "linux"))]
use std::sync::Arc;
#[cfg(any(target_os = "windows", target_os = "linux"))]
use std::sync::atomic::AtomicBool;
#[cfg(any(target_os = "windows", target_os = "linux"))]
static OSR_FRAME_READY: AtomicBool = AtomicBool::new(false);

use cef::rc::Rc as _;
use cef::{
    App, BeforeDownloadCallback, Browser, BrowserProcessHandler, BrowserSettings, Callback,
    CefString, CefStringUserfree, Client, CommandLine, ContextMenuHandler, ContextMenuParams,
    DictionaryValue, DisplayHandler, DownloadHandler, DownloadItem, DownloadItemCallback,
    Errorcode, EventFlags, FindHandler, Frame, ImplApp, ImplBeforeDownloadCallback, ImplBrowser,
    ImplBrowserHost, ImplBrowserProcessHandler, ImplClient, ImplCommandLine, ImplContextMenuHandler,
    ImplContextMenuParams, ImplCookieManager, ImplDisplayHandler, ImplDownloadHandler,
    ImplDownloadItem, ImplFindHandler,
    ImplFrame, ImplLifeSpanHandler, ImplLoadHandler, ImplMediaAccessCallback, ImplMenuModel,
    ImplPermissionHandler, ImplPermissionPromptCallback, ImplRequest, ImplRequestContext,
    ImplRequestHandler, LifeSpanHandler, LoadHandler, LogSeverity, MediaAccessCallback, MenuModel,
    PermissionHandler, PermissionPromptCallback, PermissionRequestResult, PermissionRequestTypes,
    PopupFeatures, Rect, RenderHandler, Request, RequestContext, RequestContextSettings,
    RequestHandler, RuntimeStyle, Settings, Sslinfo, TerminationStatus, WindowInfo,
    WindowOpenDisposition, WrapApp, WrapBrowserProcessHandler, WrapClient, WrapContextMenuHandler,
    WrapDisplayHandler, WrapDownloadHandler, WrapFindHandler, WrapLifeSpanHandler, WrapLoadHandler,
    WrapPermissionHandler, WrapRequestHandler, wrap_app, wrap_browser_process_handler, wrap_client,
    wrap_context_menu_handler, wrap_display_handler, wrap_download_handler, wrap_find_handler,
    wrap_life_span_handler, wrap_load_handler, wrap_permission_handler, wrap_request_handler,
};
#[cfg(any(target_os = "windows", target_os = "linux"))]
use cef::{
    ImplRenderHandler, ImplTask, KeyEvent, KeyEventType, MouseButtonType, MouseEvent,
    PaintElementType, ScreenInfo, Task, ThreadId, WrapRenderHandler, WrapTask,
    wrap_render_handler, wrap_task,
};
#[cfg(target_os = "macos")]
use dispatch2::DispatchQueue;
#[cfg(target_os = "macos")]
use objc2::rc::{Allocated, Retained};
#[cfg(target_os = "macos")]
use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Imp, Sel};
#[cfg(target_os = "macos")]
use objc2::{class, msg_send, sel};
#[cfg(target_os = "macos")]
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication,
    NSAutoresizingMaskOptions, NSView,
};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
#[cfg(target_os = "macos")]
use objc2_quartz_core::CALayer;
use solar_engine::{BrowserEngine, DownloadEvent, TabId};
use tokio::sync::mpsc;
use tracing::info;
#[cfg(target_os = "macos")]
use tracing::warn;

// ---------------------------------------------------------------------------
// Cross-platform external URL / file opener
// ---------------------------------------------------------------------------

/// Opens a URL or folder with the OS default handler without flashing a console on Windows.
pub fn open_external_target(target: &str) {
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(target).spawn();
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", target])
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .spawn();
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(target).spawn();
    }
}

/// Opens a directory in the platform's native file manager (Finder / Explorer / xdg-open).
pub fn open_folder_in_file_manager(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(path).spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer.exe").arg(path).spawn();
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}

// ---------------------------------------------------------------------------
// macOS CoreFoundation run-loop timer & Objective-C protocol patching
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
type CFRunLoopRef = *mut c_void;
#[cfg(target_os = "macos")]
type CFRunLoopTimerRef = *mut c_void;
#[cfg(target_os = "macos")]
type CFStringRef = *const c_void;
#[cfg(target_os = "macos")]
type CFAllocatorRef = *const c_void;
#[cfg(target_os = "macos")]
type CFAbsoluteTime = f64;
#[cfg(target_os = "macos")]
type CFTimeInterval = f64;
#[cfg(target_os = "macos")]
type CFIndex = isize;
#[cfg(target_os = "macos")]
type CFOptionFlags = usize;
#[cfg(target_os = "macos")]
type CFRunLoopTimerCallBack = extern "C" fn(timer: CFRunLoopTimerRef, info: *mut c_void);

#[cfg(target_os = "macos")]
#[repr(C)]
struct CFRunLoopTimerContext {
    version: CFIndex,
    info: *mut c_void,
    retain: Option<extern "C" fn(*const c_void) -> *const c_void>,
    release: Option<extern "C" fn(*const c_void)>,
    copy_description: Option<extern "C" fn(*const c_void) -> CFStringRef>,
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    static kCFRunLoopCommonModes: CFStringRef;
    fn CFRunLoopGetMain() -> CFRunLoopRef;
    fn CFAbsoluteTimeGetCurrent() -> CFAbsoluteTime;
    fn CFRunLoopTimerCreate(
        allocator: CFAllocatorRef,
        fire_date: CFAbsoluteTime,
        interval: CFTimeInterval,
        flags: CFOptionFlags,
        order: CFIndex,
        callout: CFRunLoopTimerCallBack,
        context: *mut CFRunLoopTimerContext,
    ) -> CFRunLoopTimerRef;
    fn CFRunLoopAddTimer(rl: CFRunLoopRef, timer: CFRunLoopTimerRef, mode: CFStringRef);
    fn CFRunLoopTimerSetNextFireDate(timer: CFRunLoopTimerRef, fire_date: CFAbsoluteTime);
    fn CFRunLoopTimerInvalidate(timer: CFRunLoopTimerRef);
    fn CFRunLoopWakeUp(rl: CFRunLoopRef);
    fn CFRelease(cf: *const c_void);
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct ObjcProtocol {
    _opaque: [u8; 0],
}
#[cfg(target_os = "macos")]
#[repr(C)]
struct ObjcMethod {
    _opaque: [u8; 0],
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut AnyClass;
    fn objc_getProtocol(name: *const c_char) -> *const ObjcProtocol;
    fn objc_allocateProtocol(name: *const c_char) -> *mut ObjcProtocol;
    fn objc_registerProtocol(proto: *mut ObjcProtocol);
    fn protocol_addProtocol(proto: *mut ObjcProtocol, addition: *const ObjcProtocol);
    fn protocol_addMethodDescription(
        proto: *mut ObjcProtocol,
        name: Sel,
        types: *const c_char,
        is_required_method: bool,
        is_instance_method: bool,
    );
    fn class_addProtocol(cls: *mut AnyClass, proto: *const ObjcProtocol) -> bool;
    fn class_addMethod(
        cls: *mut AnyClass,
        name: Sel,
        imp: Imp,
        types: *const c_char,
    ) -> bool;
    fn class_getInstanceMethod(cls: *const AnyClass, name: Sel) -> *mut ObjcMethod;
    fn method_getImplementation(m: *mut ObjcMethod) -> Imp;
    fn class_conformsToProtocol(cls: *const AnyClass, proto: *const ObjcProtocol) -> bool;
}

// ---------------------------------------------------------------------------
// Public events & path discovery
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum CefUiEvent {
    TitleChanged(TabId, String),
    UrlChanged(TabId, String),
    LoadingChanged {
        tab_id: TabId,
        is_loading: bool,
        can_go_back: bool,
        can_go_forward: bool,
    },
    FindResult {
        tab_id: TabId,
        count: usize,
        active_ordinal: usize,
    },
    OpenPopupTab(String),
    FullscreenChanged(TabId, bool),
    PermissionRequested {
        id: u64,
        origin: String,
        label: String,
        is_media: bool,
    },
    PermissionDismissed(u64),
    CertificateError {
        tab_id: TabId,
        url: String,
    },
    RendererCrashed {
        tab_id: TabId,
    },
    #[allow(dead_code)]
    BrowserCreated(TabId),
    BrowserClosed(TabId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CefPaths {
    pub framework_dir: PathBuf,
    pub framework_binary: PathBuf,
    pub main_bundle: Option<PathBuf>,
    pub helper_executable: Option<PathBuf>,
}

/// Resolve CEF framework/DLL, bundle, and helper paths for packaged macOS `Solar.app`,
/// packaged Windows installs (`libcef.dll` beside `solar.exe`), or dev binaries pointed at `CEF_PATH`.
#[cfg(target_os = "macos")]
pub fn resolve_cef_paths_for_exe(exe_path: &Path, env_cef_path: Option<&Path>) -> Option<CefPaths> {
    const FW_NAME: &str = "Chromium Embedded Framework.framework";
    const FW_BIN: &str = "Chromium Embedded Framework";

    // Case 1: packaged app bundle (<App>.app/Contents/MacOS/<exe>)
    if let Some(macos_dir) = exe_path.parent()
        && let Some(contents_dir) = macos_dir.parent()
        && contents_dir.file_name().and_then(|s| s.to_str()) == Some("Contents")
    {
        let fw_dir = contents_dir.join("Frameworks").join(FW_NAME);
        let fw_bin = fw_dir.join(FW_BIN);
        if fw_bin.exists() {
            let helper = contents_dir
                .join("Frameworks")
                .join("Solar Helper.app")
                .join("Contents")
                .join("MacOS")
                .join("Solar Helper");
            let main_bundle = contents_dir.parent().map(Path::to_path_buf);
            return Some(CefPaths {
                framework_dir: fw_dir,
                framework_binary: fw_bin,
                main_bundle,
                helper_executable: helper.exists().then_some(helper),
            });
        }
    }

    // Case 2: CEF_PATH environment variable (or default ~/.local/share/cef-158)
    let fallback_dir = dirs::home_dir().map(|h| h.join(".local/share/cef-158"));
    let base = env_cef_path.map(Path::to_path_buf).or(fallback_dir)?;
    let fw_dir = base.join(FW_NAME);
    let fw_bin = fw_dir.join(FW_BIN);
    if fw_bin.exists() {
        return Some(CefPaths {
            framework_dir: fw_dir,
            framework_binary: fw_bin,
            main_bundle: None,
            helper_executable: None,
        });
    }
    None
}

#[cfg(any(target_os = "windows", test))]
pub fn resolve_cef_paths_for_windows_exe(
    exe_path: &Path,
    env_cef_path: Option<&Path>,
) -> Option<CefPaths> {
    // Case 1: packaged install or cargo target dir where libcef.dll sits next to solar.exe
    if let Some(exe_dir) = exe_path.parent() {
        let dll = exe_dir.join("libcef.dll");
        if dll.exists() {
            let helper = exe_dir.join("solar-helper.exe");
            return Some(CefPaths {
                framework_dir: exe_dir.to_path_buf(),
                framework_binary: dll,
                main_bundle: None,
                helper_executable: helper.exists().then_some(helper),
            });
        }
    }

    // Case 2: CEF_PATH environment variable (or default %LOCALAPPDATA%\cef-158)
    let fallback_dir = dirs::data_local_dir().map(|d| d.join("cef-158"));
    let base = env_cef_path.map(Path::to_path_buf).or(fallback_dir)?;
    for candidate_dir in [base.clone(), base.join("Release")] {
        let dll = candidate_dir.join("libcef.dll");
        if dll.exists() {
            let helper = exe_path
                .parent()
                .map(|d| d.join("solar-helper.exe"))
                .filter(|p| p.exists());
            return Some(CefPaths {
                framework_dir: candidate_dir,
                framework_binary: dll,
                main_bundle: None,
                helper_executable: helper,
            });
        }
    }
    None
}

#[cfg(target_os = "windows")]
pub fn resolve_cef_paths_for_exe(exe_path: &Path, env_cef_path: Option<&Path>) -> Option<CefPaths> {
    resolve_cef_paths_for_windows_exe(exe_path, env_cef_path)
}

#[cfg(any(target_os = "linux", test))]
pub fn resolve_cef_paths_for_linux_exe(
    exe_path: &Path,
    env_cef_path: Option<&Path>,
) -> Option<CefPaths> {
    // Case 1: packaged install or cargo target dir where libcef.so sits next to solar
    if let Some(exe_dir) = exe_path.parent() {
        let so = exe_dir.join("libcef.so");
        if so.exists() {
            let helper = exe_dir.join("solar-helper");
            return Some(CefPaths {
                framework_dir: exe_dir.to_path_buf(),
                framework_binary: so,
                main_bundle: None,
                helper_executable: helper.exists().then_some(helper),
            });
        }
    }

    // Case 2: CEF_PATH environment variable (or default ~/.local/share/cef-158)
    let fallback_dir = dirs::data_local_dir().map(|d| d.join("cef-158"));
    let base = env_cef_path.map(Path::to_path_buf).or(fallback_dir)?;
    for candidate_dir in [base.clone(), base.join("Release")] {
        let so = candidate_dir.join("libcef.so");
        if so.exists() {
            let helper = exe_path
                .parent()
                .map(|d| d.join("solar-helper"))
                .filter(|p| p.exists());
            return Some(CefPaths {
                framework_dir: candidate_dir,
                framework_binary: so,
                main_bundle: None,
                helper_executable: helper,
            });
        }
    }
    None
}

#[cfg(target_os = "linux")]
pub fn resolve_cef_paths_for_exe(exe_path: &Path, env_cef_path: Option<&Path>) -> Option<CefPaths> {
    resolve_cef_paths_for_linux_exe(exe_path, env_cef_path)
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
pub fn resolve_cef_paths_for_exe(_exe_path: &Path, _env_cef_path: Option<&Path>) -> Option<CefPaths> {
    None
}

#[allow(dead_code)]
pub fn resolve_cef_paths() -> Option<CefPaths> {
    let exe = std::env::current_exe().ok()?;
    let env_path = std::env::var_os("CEF_PATH").map(PathBuf::from);
    resolve_cef_paths_for_exe(&exe, env_path.as_deref())
}

#[allow(dead_code)]
pub fn allocate_debug_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .ok()
        .and_then(|l| l.local_addr().ok().map(|a| a.port()))
        .unwrap_or(0)
}

#[allow(dead_code)]
pub fn cef_profile_dir() -> PathBuf {
    let solar_root = dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Solar");
    let dir = solar_root.join("Profiles").join("cef-default");
    let _ = std::fs::create_dir_all(&dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&solar_root, std::fs::Permissions::from_mode(0o700));
        let _ = std::fs::set_permissions(
            solar_root.join("Profiles"),
            std::fs::Permissions::from_mode(0o700),
        );
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    dir
}

// ---------------------------------------------------------------------------
// CEF framework / DLL loader (must remain alive for the entire process lifetime)
// ---------------------------------------------------------------------------

#[allow(dead_code)]
pub enum CefLibraryGuard {
    #[cfg(target_os = "macos")]
    Bundle(#[allow(dead_code)] cef::library_loader::LibraryLoader),
    #[cfg(target_os = "macos")]
    External,
    #[cfg(target_os = "windows")]
    WindowsLinked,
    #[cfg(target_os = "linux")]
    LinuxLinked,
}

#[cfg(target_os = "macos")]
impl Drop for CefLibraryGuard {
    fn drop(&mut self) {
        if matches!(self, Self::External) {
            let _ = cef::unload_library();
        }
    }
}

#[cfg(target_os = "macos")]
pub fn load_cef_framework() -> Option<CefLibraryGuard> {
    let exe = std::env::current_exe().ok()?;
    let paths = resolve_cef_paths()?;

    if paths.main_bundle.is_some() {
        let loader = cef::library_loader::LibraryLoader::new(&exe, false);
        if loader.load() {
            let _ = cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
            info!(framework = %paths.framework_dir.display(), "Loaded bundled CEF 158 framework");
            return Some(CefLibraryGuard::Bundle(loader));
        }
        warn!(framework = %paths.framework_dir.display(), "Failed to load bundled CEF framework");
        return None;
    }

    // Fallback: direct dlopen for dev binaries outside a .app bundle
    use std::os::unix::ffi::OsStrExt;
    let cpath = std::ffi::CString::new(paths.framework_binary.as_os_str().as_bytes()).ok()?;
    let loaded = unsafe { cef::load_library(Some(&*cpath.as_ptr().cast())) == 1 };
    if loaded {
        let _ = cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
        info!(framework = %paths.framework_binary.display(), "Loaded external CEF 158 framework");
        Some(CefLibraryGuard::External)
    } else {
        warn!(framework = %paths.framework_binary.display(), "Failed to load external CEF framework");
        None
    }
}

#[cfg(target_os = "windows")]
pub fn load_cef_framework() -> Option<CefLibraryGuard> {
    let paths = resolve_cef_paths()?;
    let _ = cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
    info!(dll = %paths.framework_binary.display(), "Verified CEF 158 Windows runtime");
    Some(CefLibraryGuard::WindowsLinked)
}

#[cfg(target_os = "linux")]
pub fn load_cef_framework() -> Option<CefLibraryGuard> {
    let paths = resolve_cef_paths()?;
    let _ = cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
    info!(so = %paths.framework_binary.display(), "Verified CEF 158 Linux runtime");
    Some(CefLibraryGuard::LinuxLinked)
}

/// On Linux, when `solar` is re-exec'd as a CEF subprocess (e.g. during `cargo run --bin solar`
/// before `solar-helper` is built), hand off immediately to `cef::execute_process` and exit.
#[cfg(target_os = "linux")]
pub fn execute_subprocess_if_needed() {
    if std::env::args().any(|arg| arg.starts_with("--type=")) {
        let _ = cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
        let args = cef::args::Args::new();
        let exit_code =
            cef::execute_process(Some(args.as_main_args()), None, std::ptr::null_mut());
        if exit_code >= 0 {
            std::process::exit(exit_code);
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
#[allow(dead_code)]
pub fn load_cef_framework() -> Option<CefLibraryGuard> {
    None
}

// ---------------------------------------------------------------------------
// macOS CrAppProtocol / CrAppControlProtocol / CefAppProtocol on GPUIApplication
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
static HANDLING_SEND_EVENT: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "macos")]
static ORIG_SEND_EVENT_IMP: OnceLock<usize> = OnceLock::new();

#[cfg(target_os = "macos")]
struct HandlingSendEventGuard(bool);
#[cfg(target_os = "macos")]
impl Drop for HandlingSendEventGuard {
    fn drop(&mut self) {
        HANDLING_SEND_EVENT.store(self.0, Ordering::Release);
    }
}

#[cfg(target_os = "macos")]
extern "C" fn app_is_handling_send_event(_this: *mut AnyObject, _cmd: Sel) -> Bool {
    Bool::new(HANDLING_SEND_EVENT.load(Ordering::Acquire))
}

#[cfg(target_os = "macos")]
extern "C" fn app_set_handling_send_event(_this: *mut AnyObject, _cmd: Sel, handling: Bool) {
    HANDLING_SEND_EVENT.store(handling.as_bool(), Ordering::Release);
}

#[cfg(target_os = "macos")]
extern "C-unwind" fn app_send_event(this: *mut AnyObject, cmd: Sel, event: *mut AnyObject) {
    let prev = HANDLING_SEND_EVENT.swap(true, Ordering::AcqRel);
    let _guard = HandlingSendEventGuard(prev);
    if let Some(&raw_imp) = ORIG_SEND_EVENT_IMP.get()
        && raw_imp != 0
    {
        let orig: extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) =
            unsafe { std::mem::transmute(raw_imp) };
        orig(this, cmd, event);
    }
}

#[cfg(target_os = "macos")]
unsafe fn ensure_protocol(
    name: &CStr,
    parent: Option<*const ObjcProtocol>,
    method: Option<(Sel, &CStr)>,
) -> *const ObjcProtocol {
    unsafe {
        let existing = objc_getProtocol(name.as_ptr());
        if !existing.is_null() {
            return existing;
        }
        let proto = objc_allocateProtocol(name.as_ptr());
        if proto.is_null() {
            return std::ptr::null();
        }
        if let Some(p) = parent
            && !p.is_null()
        {
            protocol_addProtocol(proto, p);
        }
        if let Some((sel, types)) = method {
            protocol_addMethodDescription(proto, sel, types.as_ptr(), true, true);
        }
        objc_registerProtocol(proto);
        proto
    }
}

/// Patch `GPUIApplication` (registered by `gpui_platform_macos`) to conform to Chromium's
/// `CrAppProtocol`, `CrAppControlProtocol`, and `CefAppProtocol`.
#[cfg(target_os = "macos")]
pub fn install_cr_app_protocol() -> bool {
    unsafe {
        let cls = objc_getClass(c"GPUIApplication".as_ptr());
        if cls.is_null() {
            warn!("GPUIApplication class not found; cannot install CrAppProtocol");
            return false;
        }

        let cr_app = ensure_protocol(
            c"CrAppProtocol",
            None,
            Some((sel!(isHandlingSendEvent), c"B@:")),
        );
        let cr_ctrl = ensure_protocol(
            c"CrAppControlProtocol",
            Some(cr_app),
            Some((sel!(setHandlingSendEvent:), c"v@:B")),
        );
        let cef_app = ensure_protocol(c"CefAppProtocol", Some(cr_ctrl), None);

        for proto in [cr_app, cr_ctrl, cef_app] {
            if !proto.is_null() {
                let _ = class_addProtocol(cls, proto);
            }
        }

        let ns_app_cls: *const AnyClass = class!(NSApplication);
        let orig_method = class_getInstanceMethod(ns_app_cls, sel!(sendEvent:));
        if !orig_method.is_null() {
            let imp = method_getImplementation(orig_method);
            let _ = ORIG_SEND_EVENT_IMP.set(imp as usize);
        }

        let is_imp: Imp = std::mem::transmute(
            app_is_handling_send_event as extern "C" fn(*mut AnyObject, Sel) -> Bool,
        );
        let set_imp: Imp = std::mem::transmute(
            app_set_handling_send_event as extern "C" fn(*mut AnyObject, Sel, Bool),
        );
        let send_imp: Imp = std::mem::transmute(
            app_send_event as extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject),
        );

        let _ = class_addMethod(cls, sel!(isHandlingSendEvent), is_imp, c"B@:".as_ptr());
        let _ = class_addMethod(cls, sel!(setHandlingSendEvent:), set_imp, c"v@:B".as_ptr());
        let _ = class_addMethod(cls, sel!(sendEvent:), send_imp, c"v@:@".as_ptr());

        let conforms = !cr_app.is_null()
            && !cef_app.is_null()
            && class_conformsToProtocol(cls, cr_app)
            && class_conformsToProtocol(cls, cef_app);
        info!(conforms, "Patched GPUIApplication with CrAppProtocol / CefAppProtocol");
        conforms
    }
}

// ---------------------------------------------------------------------------
// Thread-safe global Browser / permission registries & CEF message pump
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
static PUMP_TIMER: AtomicUsize = AtomicUsize::new(0);
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
static CEF_INITIALIZED: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "macos")]
static PUMP_PENDING: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "macos")]
static PUMP_REENTERED: AtomicBool = AtomicBool::new(false);

static NEXT_PERM_ID: AtomicU64 = AtomicU64::new(1);

fn browsers_map() -> &'static Mutex<HashMap<TabId, Browser>> {
    static MAP: OnceLock<Mutex<HashMap<TabId, Browser>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn media_perms_map() -> &'static Mutex<HashMap<u64, (u32, MediaAccessCallback)>> {
    static MAP: OnceLock<Mutex<HashMap<u64, (u32, MediaAccessCallback)>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn site_perms_map() -> &'static Mutex<HashMap<u64, PermissionPromptCallback>> {
    static MAP: OnceLock<Mutex<HashMap<u64, PermissionPromptCallback>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(target_os = "macos")]
thread_local! {
    static IN_PUMP_WORK: Cell<bool> = const { Cell::new(false) };
}

#[cfg(target_os = "macos")]
extern "C" fn pump_timer_callback(_timer: CFRunLoopTimerRef, _info: *mut c_void) {
    do_pump_work_guarded();
}

#[cfg(target_os = "macos")]
pub fn do_pump_work_guarded() {
    if !CEF_INITIALIZED.load(Ordering::Acquire) {
        return;
    }
    let already_in = IN_PUMP_WORK.with(|f| {
        if f.get() {
            true
        } else {
            f.set(true);
            false
        }
    });
    if already_in {
        PUMP_REENTERED.store(true, Ordering::Release);
        return;
    }
    PUMP_PENDING.store(false, Ordering::Release);
    cef::do_message_loop_work();
    IN_PUMP_WORK.with(|f| f.set(false));
    if PUMP_REENTERED.swap(false, Ordering::AcqRel) || PUMP_PENDING.load(Ordering::Acquire) {
        schedule_pump_work_main(0);
    }
}

#[cfg(target_os = "macos")]
fn ensure_pump_timer() -> CFRunLoopTimerRef {
    let existing = PUMP_TIMER.load(Ordering::Acquire) as CFRunLoopTimerRef;
    if !existing.is_null() {
        return existing;
    }
    unsafe {
        let initial_fire = CFAbsoluteTimeGetCurrent() + 0.016;
        let timer = CFRunLoopTimerCreate(
            std::ptr::null(),
            initial_fire,
            0.050,
            0,
            0,
            pump_timer_callback,
            std::ptr::null_mut(),
        );
        if !timer.is_null() {
            CFRunLoopAddTimer(CFRunLoopGetMain(), timer, kCFRunLoopCommonModes);
            PUMP_TIMER.store(timer as usize, Ordering::Release);
        }
        timer
    }
}

#[cfg(target_os = "macos")]
fn schedule_pump_work_main(delay_ms: i64) {
    let timer = PUMP_TIMER.load(Ordering::Acquire) as CFRunLoopTimerRef;
    if timer.is_null() {
        return;
    }
    let clamped_ms = delay_ms.clamp(0, 33) as f64;
    unsafe {
        let fire_at = CFAbsoluteTimeGetCurrent() + (clamped_ms / 1000.0);
        CFRunLoopTimerSetNextFireDate(timer, fire_at);
        CFRunLoopWakeUp(CFRunLoopGetMain());
    }
}

#[cfg(target_os = "macos")]
fn schedule_pump_work(delay_ms: i64) {
    PUMP_PENDING.store(true, Ordering::Release);
    DispatchQueue::main().exec_async(move || {
        if delay_ms <= 0 {
            do_pump_work_guarded();
        } else {
            schedule_pump_work_main(delay_ms);
        }
    });
}

#[cfg(not(target_os = "macos"))]
#[inline]
fn schedule_pump_work(_delay_ms: i64) {}

#[cfg(target_os = "macos")]
fn teardown_pump_timer() {
    let timer = PUMP_TIMER.swap(0, Ordering::AcqRel) as CFRunLoopTimerRef;
    if !timer.is_null() {
        unsafe {
            CFRunLoopTimerInvalidate(timer);
            CFRelease(timer);
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
wrap_task! {
    struct ClosureTask {
        func: Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>,
    }

    impl Task {
        fn execute(&self) {
            if let Ok(mut guard) = self.func.lock()
                && let Some(f) = guard.take()
            {
                f();
            }
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
fn post_to_cef_ui(f: impl FnOnce() + Send + 'static) -> bool {
    let mut task = ClosureTask::new(Arc::new(Mutex::new(Some(Box::new(f)))));
    cef::post_task(ThreadId::UI, Some(&mut task)) != 0
}

// ---------------------------------------------------------------------------
// CEF App & BrowserProcessHandler
// ---------------------------------------------------------------------------

wrap_browser_process_handler! {
    struct SolarBrowserProcessHandler;

    impl BrowserProcessHandler {
        fn on_schedule_message_pump_work(&self, delay_ms: i64) {
            schedule_pump_work(delay_ms);
        }
    }
}

wrap_app! {
    struct SolarCefApp;

    impl App {
        fn on_before_command_line_processing(
            &self,
            _process_type: Option<&CefString>,
            command_line: Option<&mut CommandLine>,
        ) {
            if let Some(cmd) = command_line {
                // Opt-in to OS Keychain-encrypted OSCrypt cookies via SOLAR_SYSTEM_KEYCHAIN_COOKIES=1;
                // default preserves existing logged-in profiles without legacy Safe Storage prompts.
                if cfg!(target_os = "macos")
                    && std::env::var("SOLAR_SYSTEM_KEYCHAIN_COOKIES").ok().as_deref() != Some("1")
                {
                    cmd.append_switch(Some(&CefString::from("use-mock-keychain")));
                }
                if cfg!(target_os = "linux")
                    && std::env::var("SOLAR_SYSTEM_KEYCHAIN_COOKIES").ok().as_deref() != Some("1")
                {
                    cmd.append_switch_with_value(
                        Some(&CefString::from("password-store")),
                        Some(&CefString::from("basic")),
                    );
                }
            }
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(SolarBrowserProcessHandler::new())
        }
    }
}

#[cfg(target_os = "macos")]
pub fn init_cef(debug_port: u16, profile_dir: &Path) -> Result<(), String> {
    let paths = resolve_cef_paths()
        .ok_or_else(|| "CEF 158 framework not found in bundle or CEF_PATH".to_owned())?;

    let args = cef::args::Args::new();
    let profile_str = profile_dir.to_string_lossy().to_string();
    let fw_str = paths.framework_dir.to_string_lossy().to_string();
    let bundle_str = paths
        .main_bundle
        .as_ref()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let helper_str = paths
        .helper_executable
        .as_ref()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    let enable_sandbox = paths.main_bundle.is_some()
        && paths.helper_executable.is_some()
        && std::env::var("SOLAR_CEF_NO_SANDBOX").ok().as_deref() != Some("1");
    let mut settings = Settings {
        size: std::mem::size_of::<cef::sys::cef_settings_t>(),
        no_sandbox: if enable_sandbox { 0 } else { 1 },
        multi_threaded_message_loop: 0,
        external_message_pump: 1,
        windowless_rendering_enabled: 0,
        persist_session_cookies: 1,
        remote_debugging_port: debug_port as i32,
        root_cache_path: CefString::from(profile_str.as_str()),
        cache_path: CefString::from(profile_str.as_str()),
        framework_dir_path: CefString::from(fw_str.as_str()),
        log_severity: LogSeverity::WARNING,
        ..Default::default()
    };
    if !bundle_str.is_empty() {
        settings.main_bundle_path = CefString::from(bundle_str.as_str());
    }
    if !helper_str.is_empty() {
        settings.browser_subprocess_path = CefString::from(helper_str.as_str());
    }

    let _ = ensure_pump_timer();
    let mut app = SolarCefApp::new();
    let ok = cef::initialize(
        Some(args.as_main_args()),
        Some(&settings),
        Some(&mut app),
        std::ptr::null_mut(),
    );
    if ok == 0 {
        teardown_pump_timer();
        return Err("cef::initialize returned 0".into());
    }

    CEF_INITIALIZED.store(true, Ordering::Release);
    schedule_pump_work(0);
    info!(
        debug_port,
        sandbox = enable_sandbox,
        profile = %profile_dir.display(),
        framework = %fw_str,
        helper = %helper_str,
        "Initialized native headed Chromium 158 (CEF)"
    );
    Ok(())
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
pub fn init_cef(debug_port: u16, profile_dir: &Path) -> Result<(), String> {
    let paths = resolve_cef_paths().ok_or_else(|| {
        if cfg!(target_os = "windows") {
            "CEF 158 Windows runtime (libcef.dll) not found beside exe or in CEF_PATH".to_owned()
        } else {
            "CEF 158 Linux runtime (libcef.so) not found beside exe or in CEF_PATH".to_owned()
        }
    })?;

    let args = cef::args::Args::new();
    let profile_str = profile_dir.to_string_lossy().to_string();
    let resources_str = paths.framework_dir.to_string_lossy().to_string();
    let locales_str = paths
        .framework_dir
        .join("locales")
        .to_string_lossy()
        .to_string();
    let helper_str = paths
        .helper_executable
        .as_ref()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    // Windows and Linux use multi-threaded CEF UI loop + windowless OSR so GPUI's swapchain
    // composites rounded chrome corners and floating Liquid Glass popovers cleanly.
    let mut settings = Settings {
        size: std::mem::size_of::<cef::sys::cef_settings_t>(),
        no_sandbox: 1,
        multi_threaded_message_loop: 1,
        external_message_pump: 0,
        windowless_rendering_enabled: 1,
        persist_session_cookies: 1,
        remote_debugging_port: debug_port as i32,
        root_cache_path: CefString::from(profile_str.as_str()),
        cache_path: CefString::from(profile_str.as_str()),
        resources_dir_path: CefString::from(resources_str.as_str()),
        locales_dir_path: CefString::from(locales_str.as_str()),
        log_severity: LogSeverity::WARNING,
        ..Default::default()
    };
    if !helper_str.is_empty() {
        settings.browser_subprocess_path = CefString::from(helper_str.as_str());
    }

    let mut app = SolarCefApp::new();
    let ok = cef::initialize(
        Some(args.as_main_args()),
        Some(&settings),
        Some(&mut app),
        std::ptr::null_mut(),
    );
    if ok == 0 {
        return Err("cef::initialize returned 0".into());
    }

    CEF_INITIALIZED.store(true, Ordering::Release);
    info!(
        debug_port,
        profile = %profile_dir.display(),
        resources = %resources_str,
        helper = %helper_str,
        "Initialized native embedded Chromium 158 (CEF OSR)"
    );
    Ok(())
}

pub fn is_cef_initialized() -> bool {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    {
        CEF_INITIALIZED.load(Ordering::Acquire)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        false
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub fn shutdown_cef() {
    if !CEF_INITIALIZED.load(Ordering::Acquire) {
        return;
    }
    let browsers: Vec<Browser> = browsers_map()
        .lock()
        .map(|m| m.values().cloned().collect())
        .unwrap_or_default();
    for b in &browsers {
        if let Some(host) = b.host() {
            host.close_browser(1);
        }
    }
    drop(browsers);
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        if browsers_map().lock().is_ok_and(|m| m.is_empty()) {
            break;
        }
        #[cfg(target_os = "macos")]
        do_pump_work_guarded();
        std::thread::sleep(Duration::from_millis(10));
    }
    if let Ok(mut m) = browsers_map().lock() {
        m.clear();
    }
    if let Ok(mut m) = media_perms_map().lock() {
        m.clear();
    }
    if let Ok(mut m) = site_perms_map().lock() {
        m.clear();
    }
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    if let Ok(mut m) = osr_tabs_map().lock() {
        m.clear();
    }
    if let Ok(mut m) = profile_request_contexts_map().lock() {
        m.clear();
    }
    #[cfg(target_os = "macos")]
    teardown_pump_timer();
    CEF_INITIALIZED.store(false, Ordering::Release);
    cef::shutdown();
    info!("CEF 158 shut down cleanly");
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn profile_request_contexts_map() -> &'static Mutex<HashMap<String, RequestContext>> {
    static MAP: OnceLock<Mutex<HashMap<String, RequestContext>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn get_or_create_profile_request_context(profile_id: &str) -> Option<RequestContext> {
    let id = solar_agent::sanitize_profile_id(profile_id);
    if id == solar_agent::DEFAULT_PROFILE_ID {
        return None;
    }
    if let Ok(map) = profile_request_contexts_map().lock()
        && let Some(existing) = map.get(&id)
    {
        return Some(existing.clone());
    }
    let settings = if id == solar_agent::GUEST_PROFILE_ID {
        RequestContextSettings {
            size: std::mem::size_of::<cef::sys::cef_request_context_settings_t>(),
            cache_path: CefString::default(),
            persist_session_cookies: 0,
            ..Default::default()
        }
    } else {
        let dir = cef_profile_dir().join(format!("solar_profile_{id}"));
        let _ = std::fs::create_dir_all(&dir);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        let dir_str = dir.to_string_lossy().to_string();
        RequestContextSettings {
            size: std::mem::size_of::<cef::sys::cef_request_context_settings_t>(),
            cache_path: CefString::from(dir_str.as_str()),
            persist_session_cookies: 1,
            ..Default::default()
        }
    };
    let ctx = cef::request_context_create_context(Some(&settings), None)?;
    if let Ok(mut map) = profile_request_contexts_map().lock() {
        map.insert(id, ctx.clone());
    }
    Some(ctx)
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub fn drop_profile_request_context(profile_id: &str) {
    let id = solar_agent::sanitize_profile_id(profile_id);
    if id == solar_agent::DEFAULT_PROFILE_ID {
        return;
    }
    if let Ok(mut map) = profile_request_contexts_map().lock() {
        map.remove(&id);
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
pub fn drop_profile_request_context(_profile_id: &str) {}

// ---------------------------------------------------------------------------
// macOS SolarTabHostView (NSView subclass hosting CEF's native CALayer view)
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
static ORIG_VIEW_LAYOUT_IMP: OnceLock<usize> = OnceLock::new();
#[cfg(target_os = "macos")]
static ORIG_VIEW_DID_ADD_SUBVIEW_IMP: OnceLock<usize> = OnceLock::new();

#[cfg(target_os = "macos")]
fn resize_subviews_to_bounds(view_ptr: *mut AnyObject) {
    if view_ptr.is_null() {
        return;
    }
    unsafe {
        let view = &*(view_ptr.cast::<NSView>());
        let bounds = view.bounds();
        if bounds.size.width < 1.0 || bounds.size.height < 1.0 {
            return;
        }
        let mask =
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable;
        for subview in view.subviews().iter() {
            subview.setAutoresizingMask(mask);
            subview.setFrame(bounds);
        }
    }
}

#[cfg(target_os = "macos")]
extern "C-unwind" fn host_view_layout(this: *mut AnyObject, cmd: Sel) {
    if let Some(&raw_imp) = ORIG_VIEW_LAYOUT_IMP.get()
        && raw_imp != 0
    {
        let orig: extern "C-unwind" fn(*mut AnyObject, Sel) =
            unsafe { std::mem::transmute(raw_imp) };
        orig(this, cmd);
    }
    resize_subviews_to_bounds(this);
}

#[cfg(target_os = "macos")]
extern "C-unwind" fn host_view_did_add_subview(
    this: *mut AnyObject,
    cmd: Sel,
    subview: *mut AnyObject,
) {
    if let Some(&raw_imp) = ORIG_VIEW_DID_ADD_SUBVIEW_IMP.get()
        && raw_imp != 0
    {
        let orig: extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) =
            unsafe { std::mem::transmute(raw_imp) };
        orig(this, cmd, subview);
    }
    resize_subviews_to_bounds(this);
}

#[cfg(target_os = "macos")]
fn solar_tab_host_view_class() -> &'static AnyClass {
    static CLS: OnceLock<&'static AnyClass> = OnceLock::new();
    CLS.get_or_init(|| {
        let name = c"SolarTabHostView";
        if let Some(existing) = AnyClass::get(name) {
            return existing;
        }
        let ns_view_cls: *const AnyClass = class!(NSView);
        unsafe {
            let m_layout = class_getInstanceMethod(ns_view_cls, sel!(layout));
            if !m_layout.is_null() {
                let _ = ORIG_VIEW_LAYOUT_IMP.set(method_getImplementation(m_layout) as usize);
            }
            let m_add = class_getInstanceMethod(ns_view_cls, sel!(didAddSubview:));
            if !m_add.is_null() {
                let _ = ORIG_VIEW_DID_ADD_SUBVIEW_IMP.set(method_getImplementation(m_add) as usize);
            }
        }
        let mut decl = ClassBuilder::new(name, class!(NSView))
            .expect("Failed to register SolarTabHostView");
        unsafe {
            decl.add_method(
                sel!(layout),
                host_view_layout as extern "C-unwind" fn(*mut AnyObject, Sel),
            );
            decl.add_method(
                sel!(didAddSubview:),
                host_view_did_add_subview
                    as extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject),
            );
        }
        decl.register()
    })
}

/// Host view that clips CEF's native Metal `CALayer` to the viewport's inner corner radius.
#[cfg(target_os = "macos")]
pub fn create_tab_host_view(corner_radius: f64, width: u32, height: u32) -> Retained<NSView> {
    let cls = solar_tab_host_view_class();
    let frame = NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(width.max(360) as f64, height.max(240) as f64),
    );
    let view: Retained<NSView> = unsafe {
        let allocated: Allocated<NSView> = msg_send![cls, alloc];
        msg_send![allocated, initWithFrame: frame]
    };
    view.setWantsLayer(true);
    view.setAutoresizesSubviews(true);
    unsafe {
        let _: () = msg_send![&*view, setClipsToBounds: true];
        let layer: *mut CALayer = msg_send![&*view, layer];
        if let Some(layer) = layer.as_ref() {
            layer.setCornerRadius(corner_radius);
            layer.setMasksToBounds(true);
        }
    }
    view
}

#[cfg(target_os = "macos")]
pub fn ns_view_as_non_null(view: &NSView) -> NonNull<c_void> {
    let ptr: *const NSView = view;
    unsafe { NonNull::new_unchecked(ptr as *mut c_void) }
}

#[cfg(target_os = "macos")]
pub fn set_app_appearance(dark: bool) {
    unsafe {
        let name_str = if dark {
            NSAppearanceNameDarkAqua
        } else {
            NSAppearanceNameAqua
        };
        if let Some(appearance) = NSAppearance::appearanceNamed(name_str) {
            let app: *mut NSApplication = msg_send![class!(NSApplication), sharedApplication];
            if let Some(app) = app.as_ref() {
                app.setAppearance(Some(&appearance));
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn set_app_appearance(_dark: bool) {}

pub fn tab_set_focus(tab_id: TabId, focus: bool) {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        post_to_cef_ui(move || {
            with_tab_browser(tab_id, |browser| {
                if let Some(host) = browser.host() {
                    host.set_focus(if focus { 1 } else { 0 });
                }
            });
        });
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        with_tab_browser(tab_id, |browser| {
            if let Some(host) = browser.host() {
                host.set_focus(if focus { 1 } else { 0 });
                schedule_pump_work(0);
            }
        });
    }
}

#[cfg(target_os = "macos")]
#[allow(dead_code)]
pub fn set_tab_view_corner_radius(view: &NSView, radius: f64) {
    unsafe {
        let layer: *mut CALayer = msg_send![view, layer];
        if let Some(layer) = layer.as_ref() {
            layer.setCornerRadius(radius);
        }
    }
}

// ---------------------------------------------------------------------------
// Windows & Linux OSR RenderHandler state & pixel/input bridge
// ---------------------------------------------------------------------------

#[cfg(any(target_os = "windows", target_os = "linux"))]
#[derive(Clone)]
struct OsrTabState {
    metrics: Arc<Mutex<(u32, u32, f32)>>,
    latest_image: Arc<Mutex<Option<Arc<gpui::RenderImage>>>>,
    is_hidden: Arc<AtomicBool>,
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
fn osr_tabs_map() -> &'static Mutex<HashMap<TabId, OsrTabState>> {
    static MAP: OnceLock<Mutex<HashMap<TabId, OsrTabState>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
wrap_render_handler! {
    struct SolarRenderHandler {
        state: OsrTabState,
    }

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            let Some(rect) = rect else {
                return;
            };
            let (w, h, _) = self
                .state
                .metrics
                .lock()
                .map(|m| *m)
                .unwrap_or((1020, 820, 1.0));
            rect.x = 0;
            rect.y = 0;
            rect.width = w.max(320) as i32;
            rect.height = h.max(240) as i32;
        }

        fn screen_info(
            &self,
            _browser: Option<&mut Browser>,
            screen_info: Option<&mut ScreenInfo>,
        ) -> ::std::os::raw::c_int {
            let Some(info) = screen_info else {
                return 0;
            };
            let (w, h, scale) = self
                .state
                .metrics
                .lock()
                .map(|m| *m)
                .unwrap_or((1020, 820, 1.0));
            let rect = Rect {
                x: 0,
                y: 0,
                width: w.max(320) as i32,
                height: h.max(240) as i32,
            };
            info.size = std::mem::size_of::<cef::sys::cef_screen_info_t>();
            info.device_scale_factor = scale.clamp(1.0, 3.0);
            info.depth = 32;
            info.depth_per_component = 8;
            info.is_monochrome = 0;
            info.rect = rect.clone();
            info.available_rect = rect;
            1
        }

        fn on_paint(
            &self,
            _browser: Option<&mut Browser>,
            type_: PaintElementType,
            _dirty_rects: Option<&[Rect]>,
            buffer: *const u8,
            width: ::std::os::raw::c_int,
            height: ::std::os::raw::c_int,
        ) {
            if type_ != PaintElementType::VIEW
                || buffer.is_null()
                || width <= 0
                || height <= 0
                || self.state.is_hidden.load(Ordering::Acquire)
            {
                return;
            }
            let w = width as u32;
            let h = height as u32;
            let byte_len = match (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(4)) {
                Some(n) => n,
                None => return,
            };
            let bgra = unsafe { std::slice::from_raw_parts(buffer, byte_len) }.to_vec();
            let Some(rgba_buf) = image::RgbaImage::from_raw(w, h, bgra) else {
                return;
            };
            let img = Arc::new(gpui::RenderImage::new(smallvec::smallvec![
                image::Frame::new(rgba_buf)
            ]));
            if let Ok(mut slot) = self.state.latest_image.lock() {
                *slot = Some(img);
            }
            OSR_FRAME_READY.store(true, Ordering::Release);
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
pub fn tab_resize_osr(tab_id: TabId, width: u32, height: u32, scale_factor: f32) {
    let w = width.max(320);
    let h = height.max(240);
    let s = scale_factor.clamp(1.0, 3.0);
    let changed = osr_tabs_map()
        .lock()
        .ok()
        .and_then(|m| m.get(&tab_id).cloned())
        .is_some_and(|st| {
            let mut m = st.metrics.lock().unwrap();
            let prev = *m;
            if prev.0 != w || prev.1 != h || (prev.2 - s).abs() > 0.01 {
                *m = (w, h, s);
                true
            } else {
                false
            }
        });
    if changed {
        post_to_cef_ui(move || {
            with_tab_browser(tab_id, |browser| {
                if let Some(host) = browser.host() {
                    host.notify_screen_info_changed();
                    host.was_resized();
                }
            });
        });
    }
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
pub fn tab_activate_osr(
    active_id: Option<TabId>,
    prev_id: Option<TabId>,
    viewport: Option<(u32, u32, f32)>,
) {
    let mut metrics_changed = false;
    if let Ok(map) = osr_tabs_map().lock() {
        if let Some(pid) = prev_id
            && Some(pid) != active_id
            && let Some(prev_st) = map.get(&pid)
        {
            prev_st.is_hidden.store(true, Ordering::Release);
        }
        if let Some(aid) = active_id
            && let Some(act_st) = map.get(&aid)
        {
            act_st.is_hidden.store(false, Ordering::Release);
            if let Some((raw_w, raw_h, raw_s)) = viewport
                && let Ok(mut m) = act_st.metrics.lock()
            {
                let w = raw_w.max(320);
                let h = raw_h.max(240);
                let s = raw_s.clamp(1.0, 3.0);
                if m.0 != w || m.1 != h || (m.2 - s).abs() > 0.01 {
                    *m = (w, h, s);
                    metrics_changed = true;
                }
            }
        }
    }
    post_to_cef_ui(move || {
        if let Some(pid) = prev_id
            && Some(pid) != active_id
        {
            with_tab_browser(pid, |browser| {
                if let Some(host) = browser.host() {
                    host.set_focus(0);
                    host.was_hidden(1);
                }
            });
        }
        if let Some(aid) = active_id {
            with_tab_browser(aid, |browser| {
                if let Some(host) = browser.host() {
                    host.was_hidden(0);
                    if metrics_changed {
                        host.notify_screen_info_changed();
                        host.was_resized();
                    }
                    host.set_focus(1);
                    host.invalidate(PaintElementType::VIEW);
                }
            });
        }
    });
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
pub fn has_osr_frame_ready() -> bool {
    OSR_FRAME_READY.load(Ordering::Acquire)
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
#[inline]
pub fn has_osr_frame_ready() -> bool {
    false
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
pub fn take_ready_osr_images() -> Vec<(TabId, Arc<gpui::RenderImage>)> {
    if !OSR_FRAME_READY.swap(false, Ordering::AcqRel) {
        return Vec::new();
    }
    let states: Vec<(TabId, OsrTabState)> = osr_tabs_map()
        .lock()
        .map(|m| m.iter().map(|(id, st)| (*id, st.clone())).collect())
        .unwrap_or_default();
    let mut out = Vec::new();
    for (tid, st) in states {
        if let Ok(mut slot) = st.latest_image.lock()
            && let Some(img) = slot.take()
        {
            out.push((tid, img));
        }
    }
    out
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
pub fn tab_send_mouse_click(
    tab_id: TabId,
    x: i32,
    y: i32,
    button: MouseButtonType,
    mouse_up: bool,
    click_count: i32,
    modifiers: u32,
) {
    post_to_cef_ui(move || {
        with_tab_browser(tab_id, |browser| {
            if let Some(host) = browser.host() {
                let ev = MouseEvent { x, y, modifiers };
                host.send_mouse_click_event(
                    Some(&ev),
                    button,
                    if mouse_up { 1 } else { 0 },
                    click_count.max(1),
                );
            }
        });
    });
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
pub fn tab_send_mouse_move(tab_id: TabId, x: i32, y: i32, modifiers: u32) {
    post_to_cef_ui(move || {
        with_tab_browser(tab_id, |browser| {
            if let Some(host) = browser.host() {
                let ev = MouseEvent { x, y, modifiers };
                host.send_mouse_move_event(Some(&ev), 0);
            }
        });
    });
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
pub fn tab_send_mouse_wheel(
    tab_id: TabId,
    x: i32,
    y: i32,
    delta_x: i32,
    delta_y: i32,
    modifiers: u32,
) {
    post_to_cef_ui(move || {
        with_tab_browser(tab_id, |browser| {
            if let Some(host) = browser.host() {
                let ev = MouseEvent { x, y, modifiers };
                host.send_mouse_wheel_event(Some(&ev), delta_x, delta_y);
            }
        });
    });
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
pub fn tab_send_key_event(
    tab_id: TabId,
    windows_key_code: i32,
    char_utf16: Option<u16>,
    modifiers: u32,
) {
    post_to_cef_ui(move || {
        with_tab_browser(tab_id, |browser| {
            if let Some(host) = browser.host() {
                let down = KeyEvent {
                    type_: KeyEventType::RAWKEYDOWN,
                    modifiers,
                    windows_key_code,
                    ..KeyEvent::default()
                };
                host.send_key_event(Some(&down));
                if let Some(ch) = char_utf16 {
                    let ch_ev = KeyEvent {
                        type_: KeyEventType::CHAR,
                        modifiers,
                        windows_key_code: ch as i32,
                        character: ch,
                        unmodified_character: ch,
                        ..KeyEvent::default()
                    };
                    host.send_key_event(Some(&ch_ev));
                }
                let up = KeyEvent {
                    type_: KeyEventType::KEYUP,
                    modifiers,
                    windows_key_code,
                    ..KeyEvent::default()
                };
                host.send_key_event(Some(&up));
            }
        });
    });
}

// ---------------------------------------------------------------------------
// CEF Client Handlers (LifeSpan, Display, Load, Find, Download, Permission,
// ContextMenu, Request, optional OSR RenderHandler)
// ---------------------------------------------------------------------------

fn cef_str_opt(s: Option<&CefString>) -> String {
    s.map(ToString::to_string).unwrap_or_default()
}

fn cef_userfree_to_string(s: CefStringUserfree) -> String {
    CefString::from(&s).to_string()
}

#[cfg(target_os = "macos")]
fn detach_browser_ns_view(browser: &Browser) {
    if let Some(host) = browser.host() {
        let wh = host.window_handle();
        if !wh.is_null() {
            unsafe {
                let view = &*(wh.cast::<NSView>());
                view.removeFromSuperview();
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
#[inline]
fn detach_browser_ns_view(_browser: &Browser) {}

wrap_life_span_handler! {
    struct SolarLifeSpanHandler {
        tab_id: TabId,
        tx: mpsc::UnboundedSender<CefUiEvent>,
    }

    impl LifeSpanHandler {
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: ::std::os::raw::c_int,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            target_disposition: WindowOpenDisposition,
            _user_gesture: ::std::os::raw::c_int,
            _popup_features: Option<&PopupFeatures>,
            _window_info: Option<&mut WindowInfo>,
            _client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            if target_disposition == WindowOpenDisposition::NEW_POPUP {
                // Preserve window.opener / postMessage for OAuth & payment popups.
                return 0;
            }
            let url = cef_str_opt(target_url);
            if !url.is_empty() {
                let _ = self.tx.send(CefUiEvent::OpenPopupTab(url));
            }
            1 // Open standard link popups as Solar tabs
        }

        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let Some(b) = browser {
                let b_clone = b.clone();
                if let Ok(mut map) = browsers_map().lock() {
                    map.insert(self.tab_id, b_clone);
                }
                #[cfg(any(target_os = "windows", target_os = "linux"))]
                if let Some(host) = b.host() {
                    let is_hidden = osr_tabs_map()
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&self.tab_id).map(|st| st.is_hidden.load(Ordering::Acquire)))
                        .unwrap_or(false);
                    if is_hidden {
                        host.was_hidden(1);
                    } else {
                        host.was_hidden(0);
                        host.invalidate(PaintElementType::VIEW);
                    }
                }
                let _ = self.tx.send(CefUiEvent::BrowserCreated(self.tab_id));
            }
        }

        fn do_close(&self, browser: Option<&mut Browser>) -> ::std::os::raw::c_int {
            if let Some(b) = browser {
                detach_browser_ns_view(b);
            }
            0
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            if let Ok(mut map) = browsers_map().lock() {
                map.remove(&self.tab_id);
            }
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            if let Ok(mut map) = osr_tabs_map().lock() {
                map.remove(&self.tab_id);
            }
            let _ = self.tx.send(CefUiEvent::BrowserClosed(self.tab_id));
        }
    }
}

wrap_display_handler! {
    struct SolarDisplayHandler {
        tab_id: TabId,
        tx: mpsc::UnboundedSender<CefUiEvent>,
    }

    impl DisplayHandler {
        fn on_address_change(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            url: Option<&CefString>,
        ) {
            if frame.is_some_and(|f| f.is_main() != 0) {
                let u = cef_str_opt(url);
                if !u.is_empty() && u != "about:blank" {
                    let _ = self.tx.send(CefUiEvent::UrlChanged(self.tab_id, u));
                }
            }
        }

        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            let t = cef_str_opt(title);
            if !t.trim().is_empty() {
                let _ = self.tx.send(CefUiEvent::TitleChanged(self.tab_id, t));
            }
        }

        fn on_fullscreen_mode_change(
            &self,
            _browser: Option<&mut Browser>,
            fullscreen: ::std::os::raw::c_int,
        ) {
            let _ = self
                .tx
                .send(CefUiEvent::FullscreenChanged(self.tab_id, fullscreen != 0));
        }
    }
}

const CMD_OPEN_LINK_NEW_TAB: i32 = 26501; // MENU_ID_USER_FIRST (26500) + 1
const CMD_INSPECT_ELEMENT: i32 = 26502; // MENU_ID_USER_FIRST (26500) + 2

fn describe_media_permissions(mask: u32) -> String {
    let mut parts = Vec::new();
    if mask & (1 | 4) != 0 {
        parts.push("microphone");
    }
    if mask & (2 | 8) != 0 {
        parts.push("camera");
    }
    if parts.is_empty() {
        "media".to_owned()
    } else {
        parts.join(" & ")
    }
}

fn describe_site_permissions(mask: u32) -> String {
    let mut parts = Vec::new();
    if mask & (*PermissionRequestTypes::GEOLOCATION.as_ref() as u32) != 0 {
        parts.push("location");
    }
    if mask & (*PermissionRequestTypes::NOTIFICATIONS.as_ref() as u32) != 0 {
        parts.push("notifications");
    }
    if mask & (*PermissionRequestTypes::CLIPBOARD.as_ref() as u32) != 0 {
        parts.push("clipboard");
    }
    if mask & (*PermissionRequestTypes::CAMERA_STREAM.as_ref() as u32) != 0 {
        parts.push("camera");
    }
    if mask & (*PermissionRequestTypes::MIC_STREAM.as_ref() as u32) != 0 {
        parts.push("microphone");
    }
    if mask & (*PermissionRequestTypes::LOCAL_NETWORK.as_ref() as u32) != 0 {
        parts.push("local network");
    }
    if parts.is_empty() {
        "site permission".to_owned()
    } else {
        parts.join(" & ")
    }
}

wrap_permission_handler! {
    struct SolarPermissionHandler {
        tx: mpsc::UnboundedSender<CefUiEvent>,
    }

    impl PermissionHandler {
        fn on_request_media_access_permission(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            requesting_origin: Option<&CefString>,
            requested_permissions: u32,
            callback: Option<&mut MediaAccessCallback>,
        ) -> ::std::os::raw::c_int {
            let Some(cb) = callback else {
                return 0;
            };
            let id = NEXT_PERM_ID.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut map) = media_perms_map().lock() {
                map.insert(id, (requested_permissions, cb.clone()));
            }
            let _ = self.tx.send(CefUiEvent::PermissionRequested {
                id,
                origin: cef_str_opt(requesting_origin),
                label: describe_media_permissions(requested_permissions),
                is_media: true,
            });
            1
        }

        fn on_show_permission_prompt(
            &self,
            _browser: Option<&mut Browser>,
            prompt_id: u64,
            requesting_origin: Option<&CefString>,
            requested_permissions: u32,
            callback: Option<&mut PermissionPromptCallback>,
        ) -> ::std::os::raw::c_int {
            let Some(cb) = callback else {
                return 0;
            };
            if let Ok(mut map) = site_perms_map().lock() {
                map.insert(prompt_id, cb.clone());
            }
            let _ = self.tx.send(CefUiEvent::PermissionRequested {
                id: prompt_id,
                origin: cef_str_opt(requesting_origin),
                label: describe_site_permissions(requested_permissions),
                is_media: false,
            });
            1
        }

        fn on_dismiss_permission_prompt(
            &self,
            _browser: Option<&mut Browser>,
            prompt_id: u64,
            _result: PermissionRequestResult,
        ) {
            if let Ok(mut map) = site_perms_map().lock() {
                map.remove(&prompt_id);
            }
            let _ = self.tx.send(CefUiEvent::PermissionDismissed(prompt_id));
        }
    }
}

wrap_context_menu_handler! {
    struct SolarContextMenuHandler {
        tab_id: TabId,
        tx: mpsc::UnboundedSender<CefUiEvent>,
    }

    impl ContextMenuHandler {
        fn on_before_context_menu(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            params: Option<&mut ContextMenuParams>,
            model: Option<&mut MenuModel>,
        ) {
            let Some(model) = model else {
                return;
            };
            let has_link = params
                .map(|p| !cef_userfree_to_string(p.link_url()).is_empty())
                .unwrap_or(false);
            if has_link {
                model.add_item(
                    CMD_OPEN_LINK_NEW_TAB,
                    Some(&CefString::from("Open Link in New Tab")),
                );
            }
            model.add_separator();
            model.add_item(
                CMD_INSPECT_ELEMENT,
                Some(&CefString::from("Inspect Element")),
            );
        }

        fn on_context_menu_command(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            params: Option<&mut ContextMenuParams>,
            command_id: ::std::os::raw::c_int,
            _event_flags: EventFlags,
        ) -> ::std::os::raw::c_int {
            if command_id == CMD_OPEN_LINK_NEW_TAB {
                if let Some(p) = params {
                    let url = cef_userfree_to_string(p.link_url());
                    if !url.is_empty() {
                        let _ = self.tx.send(CefUiEvent::OpenPopupTab(url));
                        return 1;
                    }
                }
            } else if command_id == CMD_INSPECT_ELEMENT {
                tab_show_dev_tools(self.tab_id);
                return 1;
            }
            0
        }
    }
}

wrap_load_handler! {
    struct SolarLoadHandler {
        tab_id: TabId,
        tx: mpsc::UnboundedSender<CefUiEvent>,
    }

    impl LoadHandler {
        fn on_loading_state_change(
            &self,
            _browser: Option<&mut Browser>,
            is_loading: ::std::os::raw::c_int,
            can_go_back: ::std::os::raw::c_int,
            can_go_forward: ::std::os::raw::c_int,
        ) {
            let _ = self.tx.send(CefUiEvent::LoadingChanged {
                tab_id: self.tab_id,
                is_loading: is_loading != 0,
                can_go_back: can_go_back != 0,
                can_go_forward: can_go_forward != 0,
            });
        }
    }
}

wrap_find_handler! {
    struct SolarFindHandler {
        tab_id: TabId,
        tx: mpsc::UnboundedSender<CefUiEvent>,
    }

    impl FindHandler {
        fn on_find_result(
            &self,
            _browser: Option<&mut Browser>,
            _identifier: ::std::os::raw::c_int,
            count: ::std::os::raw::c_int,
            _selection_rect: Option<&Rect>,
            active_match_ordinal: ::std::os::raw::c_int,
            _final_update: ::std::os::raw::c_int,
        ) {
            let _ = self.tx.send(CefUiEvent::FindResult {
                tab_id: self.tab_id,
                count: count.max(0) as usize,
                active_ordinal: active_match_ordinal.max(0) as usize,
            });
        }
    }
}

pub fn sanitize_download_filename(raw: &str) -> String {
    let cleaned_seps: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if c == '\\' { '/' } else { c })
        .collect();
    let leaf = Path::new(&cleaned_seps)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .trim();
    let leaf = leaf.replace('/', "_");
    let mut safe = if leaf.is_empty() || leaf == "." || leaf == ".." {
        "download".to_owned()
    } else if let Some(rest) = leaf.strip_prefix('.') {
        format!("download_{rest}")
    } else {
        leaf
    };
    if safe.chars().count() > 180 {
        safe = safe.chars().take(180).collect();
    }
    safe
}

pub fn unique_download_destination(dir: &Path, raw_name: &str) -> PathBuf {
    let clean = sanitize_download_filename(raw_name);
    let candidate = dir.join(&clean);
    if !candidate.exists() {
        return candidate;
    }
    let p = Path::new(&clean);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("download");
    let ext = p.extension().and_then(|e| e.to_str());
    for n in 1..10_000 {
        let next_name = match ext {
            Some(e) if !e.is_empty() => format!("{stem} ({n}).{e}"),
            _ => format!("{stem} ({n})"),
        };
        let next = dir.join(next_name);
        if !next.exists() {
            return next;
        }
    }
    dir.join(format!("{stem}-{}", uuid::Uuid::new_v4().simple()))
}

wrap_download_handler! {
    struct SolarDownloadHandler {
        engine: BrowserEngine,
    }

    impl DownloadHandler {
        fn can_download(
            &self,
            _browser: Option<&mut Browser>,
            url: Option<&CefString>,
            _request_method: Option<&CefString>,
        ) -> ::std::os::raw::c_int {
            let u = cef_str_opt(url).trim().to_ascii_lowercase();
            if u.starts_with("javascript:") || u.starts_with("vbscript:") || u.starts_with("about:") {
                return 0;
            }
            1
        }

        fn on_before_download(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            suggested_name: Option<&CefString>,
            callback: Option<&mut BeforeDownloadCallback>,
        ) -> ::std::os::raw::c_int {
            let name = cef_str_opt(suggested_name);
            let dl_dir = dirs::download_dir().unwrap_or_else(std::env::temp_dir);
            let dest = unique_download_destination(&dl_dir, &name);
            let final_filename = dest
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("download")
                .to_owned();
            if let Some(item) = download_item {
                self.engine.emit_download_event(DownloadEvent::Started {
                    guid: format!("cef-{}", item.id()),
                    url: cef_userfree_to_string(item.url()),
                    suggested_filename: final_filename,
                });
            }
            if let Some(cb) = callback {
                let dest_str = dest.to_string_lossy();
                cb.cont(Some(&CefString::from(dest_str.as_ref())), 0);
            }
            1
        }

        fn on_download_updated(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            _callback: Option<&mut DownloadItemCallback>,
        ) {
            if let Some(item) = download_item {
                let state = if item.is_complete() != 0 {
                    "completed"
                } else if item.is_canceled() != 0 {
                    "interrupted"
                } else {
                    "inProgress"
                };
                self.engine.emit_download_event(DownloadEvent::Progress {
                    guid: format!("cef-{}", item.id()),
                    total_bytes: item.total_bytes().max(0) as u64,
                    received_bytes: item.received_bytes().max(0) as u64,
                    state: state.to_owned(),
                });
            }
        }
    }
}

wrap_request_handler! {
    struct SolarRequestHandler {
        tab_id: TabId,
        tx: mpsc::UnboundedSender<CefUiEvent>,
    }

    impl RequestHandler {
        fn on_before_browse(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            user_gesture: ::std::os::raw::c_int,
            _is_redirect: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            if frame.is_some_and(|f| f.is_main() != 0)
                && user_gesture != 0
                && let Some(req) = request
            {
                let url = cef_userfree_to_string(req.url());
                let lower = url.to_ascii_lowercase();
                if lower.starts_with("mailto:")
                    || lower.starts_with("tel:")
                    || lower.starts_with("sms:")
                    || lower.starts_with("facetime:")
                {
                    open_external_target(&url);
                    return 1;
                }
            }
            0
        }

        fn on_open_urlfrom_tab(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            target_url: Option<&CefString>,
            target_disposition: WindowOpenDisposition,
            user_gesture: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            if user_gesture != 0
                && matches!(
                    target_disposition,
                    WindowOpenDisposition::NEW_FOREGROUND_TAB
                        | WindowOpenDisposition::NEW_BACKGROUND_TAB
                        | WindowOpenDisposition::NEW_WINDOW
                )
            {
                let url = cef_str_opt(target_url);
                if !url.is_empty() {
                    let _ = self.tx.send(CefUiEvent::OpenPopupTab(url));
                    return 1;
                }
            }
            0
        }

        fn on_certificate_error(
            &self,
            _browser: Option<&mut Browser>,
            _cert_error: Errorcode,
            request_url: Option<&CefString>,
            _ssl_info: Option<&mut Sslinfo>,
            _callback: Option<&mut Callback>,
        ) -> ::std::os::raw::c_int {
            let _ = self.tx.send(CefUiEvent::CertificateError {
                tab_id: self.tab_id,
                url: cef_str_opt(request_url),
            });
            0 // Strictly block invalid TLS certificates
        }

        fn on_render_process_terminated(
            &self,
            _browser: Option<&mut Browser>,
            _status: TerminationStatus,
            _error_code: ::std::os::raw::c_int,
            _error_string: Option<&CefString>,
        ) {
            let _ = self.tx.send(CefUiEvent::RendererCrashed {
                tab_id: self.tab_id,
            });
        }
    }
}

wrap_client! {
    struct SolarCefClient {
        life_span: LifeSpanHandler,
        display: DisplayHandler,
        load: LoadHandler,
        find: FindHandler,
        download: DownloadHandler,
        permission: PermissionHandler,
        context_menu: ContextMenuHandler,
        request: RequestHandler,
        render: Option<RenderHandler>,
    }

    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(self.life_span.clone())
        }
        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(self.display.clone())
        }
        fn load_handler(&self) -> Option<LoadHandler> {
            Some(self.load.clone())
        }
        fn find_handler(&self) -> Option<FindHandler> {
            Some(self.find.clone())
        }
        fn download_handler(&self) -> Option<DownloadHandler> {
            Some(self.download.clone())
        }
        fn permission_handler(&self) -> Option<PermissionHandler> {
            Some(self.permission.clone())
        }
        fn context_menu_handler(&self) -> Option<ContextMenuHandler> {
            Some(self.context_menu.clone())
        }
        fn request_handler(&self) -> Option<RequestHandler> {
            Some(self.request.clone())
        }
        fn render_handler(&self) -> Option<RenderHandler> {
            self.render.clone()
        }
    }
}

#[cfg(target_os = "macos")]
pub fn create_native_browser(
    tab_id: TabId,
    url: &str,
    profile_id: &str,
    host_ns_view: &NSView,
    width: u32,
    height: u32,
    _dark: bool,
    tx: mpsc::UnboundedSender<CefUiEvent>,
    engine: BrowserEngine,
) -> bool {
    if !is_cef_initialized() {
        return false;
    }
    let parent_ptr = ns_view_as_non_null(host_ns_view).as_ptr();
    let bounds = Rect {
        x: 0,
        y: 0,
        width: width.max(320) as i32,
        height: height.max(240) as i32,
    };
    let mut window_info = WindowInfo::default().set_as_child(parent_ptr, &bounds);
    window_info.runtime_style = RuntimeStyle::ALLOY;

    let mut client = SolarCefClient::new(
        SolarLifeSpanHandler::new(tab_id, tx.clone()),
        SolarDisplayHandler::new(tab_id, tx.clone()),
        SolarLoadHandler::new(tab_id, tx.clone()),
        SolarFindHandler::new(tab_id, tx.clone()),
        SolarDownloadHandler::new(engine),
        SolarPermissionHandler::new(tx.clone()),
        SolarContextMenuHandler::new(tab_id, tx.clone()),
        SolarRequestHandler::new(tab_id, tx),
        None,
    );
    let browser_settings = BrowserSettings::default();
    let target_url = CefString::from(url);
    let mut req_ctx = get_or_create_profile_request_context(profile_id);

    let browser = cef::browser_host_create_browser_sync(
        Some(&window_info),
        Some(&mut client),
        Some(&target_url),
        Some(&browser_settings),
        None,
        req_ctx.as_mut(),
    );
    if let Some(b) = browser {
        if let Ok(mut map) = browsers_map().lock() {
            map.insert(tab_id, b);
        }
        schedule_pump_work(0);
        true
    } else {
        false
    }
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
#[allow(clippy::too_many_arguments)]
pub fn create_osr_browser(
    tab_id: TabId,
    url: &str,
    profile_id: &str,
    parent_window: cef::sys::cef_window_handle_t,
    width: u32,
    height: u32,
    scale_factor: f32,
    is_active: bool,
    tx: mpsc::UnboundedSender<CefUiEvent>,
    engine: BrowserEngine,
) -> bool {
    if !is_cef_initialized() {
        return false;
    }
    let state = OsrTabState {
        metrics: Arc::new(Mutex::new((
            width.max(320),
            height.max(240),
            scale_factor.clamp(1.0, 3.0),
        ))),
        latest_image: Arc::new(Mutex::new(None)),
        is_hidden: Arc::new(AtomicBool::new(!is_active)),
    };
    if let Ok(mut map) = osr_tabs_map().lock() {
        map.insert(tab_id, state.clone());
    }

    let mut window_info = WindowInfo::default().set_as_windowless(parent_window);
    window_info.runtime_style = RuntimeStyle::ALLOY;

    let mut client = SolarCefClient::new(
        SolarLifeSpanHandler::new(tab_id, tx.clone()),
        SolarDisplayHandler::new(tab_id, tx.clone()),
        SolarLoadHandler::new(tab_id, tx.clone()),
        SolarFindHandler::new(tab_id, tx.clone()),
        SolarDownloadHandler::new(engine),
        SolarPermissionHandler::new(tx.clone()),
        SolarContextMenuHandler::new(tab_id, tx.clone()),
        SolarRequestHandler::new(tab_id, tx),
        Some(SolarRenderHandler::new(state)),
    );
    let browser_settings = BrowserSettings {
        windowless_frame_rate: 60,
        background_color: 0xFFFF_FFFF, // Opaque white default canvas for unstyled pages
        ..BrowserSettings::default()
    };
    let target_url = CefString::from(url);
    let mut req_ctx = get_or_create_profile_request_context(profile_id);

    let ok = cef::browser_host_create_browser(
        Some(&window_info),
        Some(&mut client),
        Some(&target_url),
        Some(&browser_settings),
        None,
        req_ctx.as_mut(),
    ) != 0;
    if !ok
        && let Ok(mut map) = osr_tabs_map().lock()
    {
        map.remove(&tab_id);
    }
    ok
}

fn with_tab_browser<R>(tab_id: TabId, f: impl FnOnce(&Browser) -> R) -> Option<R> {
    let browser = browsers_map().lock().ok()?.get(&tab_id).cloned()?;
    Some(f(&browser))
}

pub fn tab_navigate(tab_id: TabId, url: &str) {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        let owned_url = url.to_owned();
        post_to_cef_ui(move || {
            with_tab_browser(tab_id, |browser| {
                if let Some(frame) = browser.main_frame() {
                    frame.load_url(Some(&CefString::from(owned_url.as_str())));
                }
            });
        });
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        with_tab_browser(tab_id, |browser| {
            if let Some(frame) = browser.main_frame() {
                frame.load_url(Some(&CefString::from(url)));
                schedule_pump_work(0);
            }
        });
    }
}

pub fn tab_go_back(tab_id: TabId) {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        post_to_cef_ui(move || {
            with_tab_browser(tab_id, |browser| browser.go_back());
        });
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        with_tab_browser(tab_id, |browser| {
            browser.go_back();
            schedule_pump_work(0);
        });
    }
}

pub fn tab_go_forward(tab_id: TabId) {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        post_to_cef_ui(move || {
            with_tab_browser(tab_id, |browser| browser.go_forward());
        });
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        with_tab_browser(tab_id, |browser| {
            browser.go_forward();
            schedule_pump_work(0);
        });
    }
}

pub fn tab_reload(tab_id: TabId) {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        post_to_cef_ui(move || {
            with_tab_browser(tab_id, |browser| browser.reload());
        });
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        with_tab_browser(tab_id, |browser| {
            browser.reload();
            schedule_pump_work(0);
        });
    }
}

pub fn tab_reload_ignore_cache(tab_id: TabId) {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        post_to_cef_ui(move || {
            with_tab_browser(tab_id, |browser| browser.reload_ignore_cache());
        });
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        with_tab_browser(tab_id, |browser| {
            browser.reload_ignore_cache();
            schedule_pump_work(0);
        });
    }
}

pub fn tab_set_muted(tab_id: TabId, muted: bool) {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        post_to_cef_ui(move || {
            with_tab_browser(tab_id, |browser| {
                if let Some(host) = browser.host() {
                    host.set_audio_muted(i32::from(muted));
                }
            });
        });
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        with_tab_browser(tab_id, |browser| {
            if let Some(host) = browser.host() {
                host.set_audio_muted(i32::from(muted));
                schedule_pump_work(0);
            }
        });
    }
}

pub fn tab_print(tab_id: TabId) {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        post_to_cef_ui(move || {
            with_tab_browser(tab_id, |browser| {
                if let Some(host) = browser.host() {
                    host.print();
                }
            });
        });
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        with_tab_browser(tab_id, |browser| {
            if let Some(host) = browser.host() {
                host.print();
                schedule_pump_work(0);
            }
        });
    }
}

pub fn tab_zoom_delta(tab_id: TabId, delta: f64) {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        post_to_cef_ui(move || {
            with_tab_browser(tab_id, |browser| {
                if let Some(host) = browser.host() {
                    let next = (host.zoom_level() + delta).clamp(-4.0, 5.0);
                    host.set_zoom_level(next);
                }
            });
        });
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        with_tab_browser(tab_id, |browser| {
            if let Some(host) = browser.host() {
                let next = (host.zoom_level() + delta).clamp(-4.0, 5.0);
                host.set_zoom_level(next);
                schedule_pump_work(0);
            }
        });
    }
}

pub fn tab_zoom_reset(tab_id: TabId) {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        post_to_cef_ui(move || {
            with_tab_browser(tab_id, |browser| {
                if let Some(host) = browser.host() {
                    host.set_zoom_level(0.0);
                }
            });
        });
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        with_tab_browser(tab_id, |browser| {
            if let Some(host) = browser.host() {
                host.set_zoom_level(0.0);
                schedule_pump_work(0);
            }
        });
    }
}

pub fn respond_permission_prompt(id: u64, is_media: bool, allow: bool) {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        post_to_cef_ui(move || {
            respond_permission_prompt_inner(id, is_media, allow);
        });
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        respond_permission_prompt_inner(id, is_media, allow);
    }
}

fn respond_permission_prompt_inner(id: u64, is_media: bool, allow: bool) {
    if is_media {
        let entry = media_perms_map().lock().ok().and_then(|mut m| m.remove(&id));
        if let Some((bits, cb)) = entry {
            if allow {
                cb.cont(bits);
            } else {
                cb.cancel();
            }
            schedule_pump_work(0);
        }
    } else {
        let entry = site_perms_map().lock().ok().and_then(|mut m| m.remove(&id));
        if let Some(cb) = entry {
            cb.cont(if allow {
                PermissionRequestResult::ACCEPT
            } else {
                PermissionRequestResult::DENY
            });
            schedule_pump_work(0);
        }
    }
}

pub fn clear_browsing_cookies_for_profile(profile_id: &str) -> bool {
    if !is_cef_initialized() {
        return false;
    }
    let id = solar_agent::sanitize_profile_id(profile_id);
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        post_to_cef_ui(move || {
            let mgr = if id == solar_agent::DEFAULT_PROFILE_ID {
                cef::cookie_manager_get_global_manager(None)
            } else {
                get_or_create_profile_request_context(&id)
                    .and_then(|ctx| ctx.cookie_manager(None))
            };
            if let Some(mgr) = mgr {
                let _ = mgr.delete_cookies(None, None, None);
                let _ = mgr.flush_store(None);
            }
        })
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let mgr = if id == solar_agent::DEFAULT_PROFILE_ID {
            cef::cookie_manager_get_global_manager(None)
        } else {
            get_or_create_profile_request_context(&id).and_then(|ctx| ctx.cookie_manager(None))
        };
        if let Some(mgr) = mgr {
            let ok = mgr.delete_cookies(None, None, None) != 0;
            let _ = mgr.flush_store(None);
            schedule_pump_work(0);
            ok
        } else {
            false
        }
    }
}

#[allow(dead_code)]
pub fn clear_browsing_cookies() -> bool {
    clear_browsing_cookies_for_profile(solar_agent::DEFAULT_PROFILE_ID)
}

pub fn tab_close(tab_id: TabId) {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        if let Ok(mut map) = osr_tabs_map().lock() {
            map.remove(&tab_id);
        }
        post_to_cef_ui(move || {
            let browser = browsers_map()
                .lock()
                .ok()
                .and_then(|m| m.get(&tab_id).cloned());
            if let Some(browser) = browser
                && let Some(host) = browser.host()
            {
                detach_browser_ns_view(&browser);
                host.close_browser(1);
            }
        });
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let browser = browsers_map()
            .lock()
            .ok()
            .and_then(|m| m.get(&tab_id).cloned());
        if let Some(browser) = browser
            && let Some(host) = browser.host()
        {
            detach_browser_ns_view(&browser);
            host.close_browser(1);
            schedule_pump_work(0);
        }
    }
}

pub fn tab_find(tab_id: TabId, query: &str, forward: bool, find_next: bool) {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        let owned_query = query.to_owned();
        post_to_cef_ui(move || {
            with_tab_browser(tab_id, |browser| {
                if let Some(host) = browser.host() {
                    if owned_query.is_empty() {
                        host.stop_finding(1);
                    } else {
                        host.find(
                            Some(&CefString::from(owned_query.as_str())),
                            if forward { 1 } else { 0 },
                            0,
                            if find_next { 1 } else { 0 },
                        );
                    }
                }
            });
        });
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        with_tab_browser(tab_id, |browser| {
            if let Some(host) = browser.host() {
                if query.is_empty() {
                    host.stop_finding(1);
                } else {
                    host.find(
                        Some(&CefString::from(query)),
                        if forward { 1 } else { 0 },
                        0,
                        if find_next { 1 } else { 0 },
                    );
                }
                schedule_pump_work(0);
            }
        });
    }
}

pub fn tab_stop_finding(tab_id: TabId) {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        post_to_cef_ui(move || {
            with_tab_browser(tab_id, |browser| {
                if let Some(host) = browser.host() {
                    host.stop_finding(1);
                }
            });
        });
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        with_tab_browser(tab_id, |browser| {
            if let Some(host) = browser.host() {
                host.stop_finding(1);
                schedule_pump_work(0);
            }
        });
    }
}

pub fn tab_show_dev_tools(tab_id: TabId) {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        post_to_cef_ui(move || {
            with_tab_browser(tab_id, |browser| {
                if let Some(host) = browser.host() {
                    let window_info = WindowInfo::default();
                    let settings = BrowserSettings::default();
                    host.show_dev_tools(Some(&window_info), None, Some(&settings), None);
                }
            });
        });
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        with_tab_browser(tab_id, |browser| {
            if let Some(host) = browser.host() {
                let window_info = WindowInfo::default();
                let settings = BrowserSettings::default();
                host.show_dev_tools(Some(&window_info), None, Some(&settings), None);
                schedule_pump_work(0);
            }
        });
    }
}

#[cfg(target_os = "macos")]
#[allow(dead_code)]
pub fn make_app_appearance_name(dark: bool) -> Retained<NSString> {
    if dark {
        unsafe { NSAppearanceNameDarkAqua.to_owned() }
    } else {
        unsafe { NSAppearanceNameAqua.to_owned() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn resolve_cef_paths_detects_env_framework() {
        let tmp = std::env::temp_dir().join("solar-cef-path-test");
        let fw_bin = tmp
            .join("Chromium Embedded Framework.framework")
            .join("Chromium Embedded Framework");
        std::fs::create_dir_all(fw_bin.parent().unwrap()).unwrap();
        std::fs::write(&fw_bin, b"stub").unwrap();

        let fake_exe = tmp.join("target/debug/solar");
        let resolved = resolve_cef_paths_for_exe(&fake_exe, Some(&tmp)).unwrap();
        assert_eq!(resolved.framework_binary, fw_bin);
        assert!(resolved.main_bundle.is_none());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn resolve_cef_paths_prefers_app_bundle() {
        let tmp = std::env::temp_dir().join("solar-cef-bundle-test");
        let app = tmp.join("Solar.app");
        let exe = app.join("Contents/MacOS/solar");
        let fw_bin = app
            .join("Contents/Frameworks/Chromium Embedded Framework.framework")
            .join("Chromium Embedded Framework");
        let helper = app.join("Contents/Frameworks/Solar Helper.app/Contents/MacOS/Solar Helper");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::create_dir_all(fw_bin.parent().unwrap()).unwrap();
        std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"bin").unwrap();
        std::fs::write(&fw_bin, b"fw").unwrap();
        std::fs::write(&helper, b"helper").unwrap();

        let resolved = resolve_cef_paths_for_exe(&exe, None).unwrap();
        assert_eq!(resolved.main_bundle.as_deref(), Some(app.as_path()));
        assert_eq!(resolved.helper_executable.as_deref(), Some(helper.as_path()));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn resolve_cef_paths_windows_finds_sibling_and_env_dll() {
        let tmp = std::env::temp_dir().join(format!("solar-cef-win-test-{}", uuid::Uuid::new_v4()));
        let dist = tmp.join("Solar");
        let exe = dist.join("solar.exe");
        let dll = dist.join("libcef.dll");
        let helper = dist.join("solar-helper.exe");
        std::fs::create_dir_all(&dist).unwrap();
        std::fs::write(&exe, b"exe").unwrap();
        std::fs::write(&dll, b"dll").unwrap();
        std::fs::write(&helper, b"helper").unwrap();

        let resolved = resolve_cef_paths_for_windows_exe(&exe, None).unwrap();
        assert_eq!(resolved.framework_binary, dll);
        assert_eq!(resolved.helper_executable.as_deref(), Some(helper.as_path()));

        let env_dir = tmp.join("cef-env");
        let env_release = env_dir.join("Release");
        let env_dll = env_release.join("libcef.dll");
        std::fs::create_dir_all(&env_release).unwrap();
        std::fs::write(&env_dll, b"dll").unwrap();

        let dev_exe = tmp.join("target/debug/solar.exe");
        let resolved_env = resolve_cef_paths_for_windows_exe(&dev_exe, Some(&env_dir)).unwrap();
        assert_eq!(resolved_env.framework_binary, env_dll);
        assert_eq!(resolved_env.framework_dir, env_release);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn resolve_cef_paths_linux_finds_sibling_and_env_so() {
        let tmp =
            std::env::temp_dir().join(format!("solar-cef-linux-test-{}", uuid::Uuid::new_v4()));
        let dist = tmp.join("solar-linux");
        let exe = dist.join("solar");
        let so = dist.join("libcef.so");
        let helper = dist.join("solar-helper");
        std::fs::create_dir_all(&dist).unwrap();
        std::fs::write(&exe, b"exe").unwrap();
        std::fs::write(&so, b"so").unwrap();
        std::fs::write(&helper, b"helper").unwrap();

        let resolved = resolve_cef_paths_for_linux_exe(&exe, None).unwrap();
        assert_eq!(resolved.framework_binary, so);
        assert_eq!(resolved.helper_executable.as_deref(), Some(helper.as_path()));

        let env_dir = tmp.join("cef-env");
        let env_release = env_dir.join("Release");
        let env_so = env_release.join("libcef.so");
        std::fs::create_dir_all(&env_release).unwrap();
        std::fs::write(&env_so, b"so").unwrap();

        let dev_exe = tmp.join("target/debug/solar");
        let resolved_env = resolve_cef_paths_for_linux_exe(&dev_exe, Some(&env_dir)).unwrap();
        assert_eq!(resolved_env.framework_binary, env_so);
        assert_eq!(resolved_env.framework_dir, env_release);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sanitize_download_filename_blocks_traversal_and_dotfiles() {
        assert_eq!(sanitize_download_filename("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_download_filename("/tmp/evil/payload.dmg"), "payload.dmg");
        assert_eq!(sanitize_download_filename("..\\..\\win.exe"), "win.exe");
        assert_eq!(sanitize_download_filename(".zshrc"), "download_zshrc");
        assert_eq!(sanitize_download_filename(".."), "download");
        assert_eq!(sanitize_download_filename("   \n\t "), "download");
        assert_eq!(sanitize_download_filename("report.pdf"), "report.pdf");
    }

    #[test]
    fn unique_download_destination_avoids_overwriting_existing_files() {
        let tmp = std::env::temp_dir().join(format!("solar-dl-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        let first = unique_download_destination(&tmp, "notes.txt");
        assert_eq!(first.file_name().and_then(|s| s.to_str()), Some("notes.txt"));
        std::fs::write(&first, b"a").unwrap();

        let second = unique_download_destination(&tmp, "notes.txt");
        assert_eq!(second.file_name().and_then(|s| s.to_str()), Some("notes (1).txt"));
        std::fs::write(&second, b"b").unwrap();

        let third = unique_download_destination(&tmp, "../../notes.txt");
        assert_eq!(third.file_name().and_then(|s| s.to_str()), Some("notes (2).txt"));
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
