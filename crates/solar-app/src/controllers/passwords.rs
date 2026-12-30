use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TouchIdAvailability {
    pub biometrics: bool,
    pub device_owner: bool,
}

impl TouchIdAvailability {
    pub fn label(&self) -> &'static str {
        if self.biometrics {
            if cfg!(target_os = "windows") {
                "Windows Hello Ready"
            } else {
                "Touch ID Ready"
            }
        } else if self.device_owner {
            if cfg!(target_os = "windows") {
                "Windows Vault Ready"
            } else if cfg!(target_os = "linux") {
                "Linux Secret Service Ready"
            } else {
                "macOS Passcode"
            }
        } else {
            "Unavailable"
        }
    }

    #[allow(dead_code)]
    pub fn is_available(&self) -> bool {
        self.biometrics || self.device_owner
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordManagerKind {
    #[allow(dead_code)]
    MacOsKeychain,
    #[allow(dead_code)]
    WindowsCredentialManager,
    #[allow(dead_code)]
    LinuxSecretService,
    OnePasswordCli,
    BitwardenCli,
    PassCli,
}

impl PasswordManagerKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::MacOsKeychain => "macOS Keychain",
            Self::WindowsCredentialManager => "Windows Credential Manager",
            Self::LinuxSecretService => "Linux Secret Service",
            Self::OnePasswordCli => "1Password",
            Self::BitwardenCli => "Bitwarden CLI",
            Self::PassCli => "pass (GPG Store)",
        }
    }
}

#[derive(Debug, Clone)]
pub struct DetectedPasswordManager {
    pub kind: PasswordManagerKind,
    pub available: bool,
    pub detail: String,
    #[allow(dead_code)]
    pub binary_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedAccountHint {
    pub host: String,
    pub username: String,
    pub manager: PasswordManagerKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginFieldKind {
    Username,
    Password,
    NewPassword,
    Otp,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginSignalKind {
    FormDetected,
    InputFocused,
    InputBlurred,
    DraftUpdated,
    CredentialsSubmitted,
}

#[derive(Clone, PartialEq)]
pub struct DetectedLoginSignal {
    pub kind: LoginSignalKind,
    pub host: String,
    pub url: String,
    pub has_user_input: bool,
    pub has_pass_input: bool,
    pub username: String,
    pub password: String,
    pub field_kind: Option<LoginFieldKind>,
    pub rect: Option<InputRect>,
}

impl std::fmt::Debug for DetectedLoginSignal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DetectedLoginSignal")
            .field("kind", &self.kind)
            .field("host", &self.host)
            .field("url", &self.url)
            .field("has_user_input", &self.has_user_input)
            .field("has_pass_input", &self.has_pass_input)
            .field("username", &self.username)
            .field("field_kind", &self.field_kind)
            .field("rect", &self.rect)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone)]
pub struct StoredCredential {
    pub manager: PasswordManagerKind,
    pub host: String,
    pub username: String,
    pub password: String,
    pub otp: Option<String>,
}

impl std::fmt::Debug for StoredCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredCredential")
            .field("manager", &self.manager)
            .field("host", &self.host)
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .field("otp", &self.otp.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

#[cfg(target_os = "macos")]
mod macos_auth {
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    use super::TouchIdAvailability;

    #[link(name = "LocalAuthentication", kind = "framework")]
    unsafe extern "C" {}

    const LA_POLICY_BIOMETRICS: isize = 1;
    const LA_POLICY_DEVICE_OWNER: isize = 2;

    /// Thread-safe wrapper around an already-authenticated `LAContext` so
    /// `Security.framework` can reuse the Touch ID session via `kSecUseAuthenticationContext`.
    pub struct AuthenticatedLaContext(Retained<AnyObject>);
    unsafe impl Send for AuthenticatedLaContext {}

    impl AuthenticatedLaContext {
        pub fn as_ptr(&self) -> *const std::ffi::c_void {
            (&*self.0 as *const AnyObject).cast()
        }
    }

    pub fn check_availability() -> TouchIdAvailability {
        unsafe {
            let cls = class!(LAContext);
            let ctx: Option<Retained<AnyObject>> = msg_send![cls, new];
            let Some(ctx) = ctx else {
                return TouchIdAvailability {
                    biometrics: false,
                    device_owner: false,
                };
            };
            let bio: Bool = msg_send![
                &*ctx,
                canEvaluatePolicy: LA_POLICY_BIOMETRICS,
                error: std::ptr::null_mut::<*mut AnyObject>()
            ];
            let owner: Bool = msg_send![
                &*ctx,
                canEvaluatePolicy: LA_POLICY_DEVICE_OWNER,
                error: std::ptr::null_mut::<*mut AnyObject>()
            ];
            TouchIdAvailability {
                biometrics: bio.as_bool(),
                device_owner: owner.as_bool(),
            }
        }
    }

    /// Evaluates Touch ID (falling back to Apple Watch / macOS login password) and
    /// returns the authenticated `LAContext` for direct `Security.framework` reuse.
    /// Must always be called from a blocking background thread, never the GPUI UI thread.
    pub fn authenticate_and_return_context(reason: &str) -> Result<AuthenticatedLaContext, String> {
        let (tx, rx) = mpsc::channel::<Result<(), String>>();
        let tx = Arc::new(Mutex::new(Some(tx)));

        let ctx: Retained<AnyObject> = unsafe {
            let cls = class!(LAContext);
            let ctx: Option<Retained<AnyObject>> = msg_send![cls, new];
            let ctx = ctx.ok_or_else(|| "Unable to create LAContext".to_owned())?;

            let can_owner: Bool = msg_send![
                &*ctx,
                canEvaluatePolicy: LA_POLICY_DEVICE_OWNER,
                error: std::ptr::null_mut::<*mut AnyObject>()
            ];
            let can_bio: Bool = msg_send![
                &*ctx,
                canEvaluatePolicy: LA_POLICY_BIOMETRICS,
                error: std::ptr::null_mut::<*mut AnyObject>()
            ];
            let policy = if can_owner.as_bool() {
                LA_POLICY_DEVICE_OWNER
            } else if can_bio.as_bool() {
                LA_POLICY_BIOMETRICS
            } else {
                return Err("Touch ID and macOS passcode authentication are unavailable".to_owned());
            };

            let ns_reason = NSString::from_str(reason);
            let tx_cb = Arc::clone(&tx);
            let block = RcBlock::new(move |success: Bool, err: *mut AnyObject| {
                let res = if success.as_bool() {
                    Ok(())
                } else {
                    let msg = if !err.is_null() {
                        let desc: Option<Retained<NSString>> =
                            msg_send![err, localizedDescription];
                        desc.map(|s| s.to_string())
                            .unwrap_or_else(|| "Authentication cancelled".to_owned())
                    } else {
                        "Authentication cancelled".to_owned()
                    };
                    Err(msg)
                };
                if let Ok(mut guard) = tx_cb.lock()
                    && let Some(sender) = guard.take()
                {
                    let _ = sender.send(res);
                }
            });

            let _: () = msg_send![
                &*ctx,
                evaluatePolicy: policy,
                localizedReason: &*ns_reason,
                reply: &*block
            ];
            ctx
        };

        rx.recv_timeout(Duration::from_secs(60))
            .map_err(|_| "Touch ID authentication timed out".to_owned())??;
        Ok(AuthenticatedLaContext(ctx))
    }

    pub fn authenticate(reason: &str) -> Result<(), String> {
        authenticate_and_return_context(reason).map(|_| ())
    }
}

#[cfg(target_os = "macos")]
mod macos_keychain {
    use std::collections::HashSet;
    use std::ffi::{CStr, c_void};
    use std::ptr;

    use core_foundation::array::{CFArrayGetCount, CFArrayGetTypeID, CFArrayGetValueAtIndex, CFArrayRef};
    use core_foundation::base::{CFGetTypeID, CFRelease, CFTypeRef, TCFType, kCFAllocatorDefault};
    use core_foundation::boolean::CFBoolean;
    use core_foundation::data::{CFData, CFDataGetBytePtr, CFDataGetLength, CFDataGetTypeID, CFDataRef};
    use core_foundation::dictionary::{
        CFDictionaryCreate, CFDictionaryGetTypeID, CFDictionaryGetValue, CFDictionaryRef,
        kCFTypeDictionaryKeyCallBacks, kCFTypeDictionaryValueCallBacks,
    };
    use core_foundation::string::{
        CFString, CFStringGetCString, CFStringGetLength, CFStringGetMaximumSizeForEncoding,
        CFStringGetTypeID, CFStringRef, kCFStringEncodingUTF8,
    };

    use super::macos_auth::AuthenticatedLaContext;
    use super::{PasswordManagerKind, SavedAccountHint, StoredCredential};

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        static kSecClass: CFTypeRef;
        static kSecClassInternetPassword: CFTypeRef;
        static kSecAttrServer: CFTypeRef;
        static kSecAttrAccount: CFTypeRef;
        static kSecAttrProtocol: CFTypeRef;
        static kSecAttrProtocolHTTPS: CFTypeRef;
        static kSecAttrLabel: CFTypeRef;
        static kSecAttrDescription: CFTypeRef;
        static kSecAttrComment: CFTypeRef;
        static kSecAttrAccessControl: CFTypeRef;
        static kSecAttrAccessibleWhenUnlockedThisDeviceOnly: CFTypeRef;
        static kSecValueData: CFTypeRef;
        static kSecReturnAttributes: CFTypeRef;
        static kSecReturnData: CFTypeRef;
        static kSecMatchLimit: CFTypeRef;
        static kSecMatchLimitAll: CFTypeRef;
        static kSecMatchLimitOne: CFTypeRef;
        static kSecUseAuthenticationContext: CFTypeRef;
        static kSecUseAuthenticationUI: CFTypeRef;
        static kSecUseAuthenticationUISkip: CFTypeRef;
        static kSecUseDataProtectionKeychain: CFTypeRef;

        fn SecAccessControlCreateWithFlags(
            allocator: CFTypeRef,
            protection: CFTypeRef,
            flags: usize,
            error: *mut CFTypeRef,
        ) -> CFTypeRef;
        fn SecItemCopyMatching(query: CFDictionaryRef, result: *mut CFTypeRef) -> i32;
        fn SecItemAdd(attributes: CFDictionaryRef, result: *mut CFTypeRef) -> i32;
        fn SecItemUpdate(query: CFDictionaryRef, attributes_to_update: CFDictionaryRef) -> i32;
        fn SecItemDelete(query: CFDictionaryRef) -> i32;
    }

    const ERR_SEC_SUCCESS: i32 = 0;
    const ERR_SEC_NO_ACCESS_FOR_ITEM: i32 = -25243;
    const ERR_SEC_DUPLICATE_ITEM: i32 = -25299;
    #[cfg(test)]
    const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;
    const ERR_SEC_MISSING_ENTITLEMENT: i32 = -34018;
    const K_SEC_ACCESS_CONTROL_USER_PRESENCE: usize = 1 << 0;

    fn create_touch_id_access_control() -> Option<OwnedCf> {
        let mut err: CFTypeRef = ptr::null();
        let ac = unsafe {
            SecAccessControlCreateWithFlags(
                kCFAllocatorDefault,
                kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
                K_SEC_ACCESS_CONTROL_USER_PRESENCE,
                &mut err,
            )
        };
        if !err.is_null() {
            unsafe { CFRelease(err) };
        }
        (!ac.is_null()).then_some(OwnedCf(ac))
    }

    struct OwnedCf(CFTypeRef);
    impl Drop for OwnedCf {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    fn make_cf_dict(pairs: &[(CFTypeRef, CFTypeRef)]) -> OwnedCf {
        let keys: Vec<*const c_void> = pairs.iter().map(|(k, _)| *k).collect();
        let values: Vec<*const c_void> = pairs.iter().map(|(_, v)| *v).collect();
        let dict = unsafe {
            CFDictionaryCreate(
                kCFAllocatorDefault,
                keys.as_ptr(),
                values.as_ptr(),
                pairs.len() as isize,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            )
        };
        OwnedCf(dict.cast())
    }

    unsafe fn cf_string_to_rust(ptr: CFTypeRef) -> Option<String> {
        if ptr.is_null() || unsafe { CFGetTypeID(ptr) != CFStringGetTypeID() } {
            return None;
        }
        let sref = ptr as CFStringRef;
        let len = unsafe { CFStringGetLength(sref) };
        let max_size = unsafe { CFStringGetMaximumSizeForEncoding(len, kCFStringEncodingUTF8) } + 1;
        let mut buf = vec![0u8; max_size as usize];
        let ok = unsafe {
            CFStringGetCString(sref, buf.as_mut_ptr().cast(), max_size, kCFStringEncodingUTF8)
        };
        if ok == 0 {
            return None;
        }
        let cstr = unsafe { CStr::from_ptr(buf.as_ptr().cast()) };
        Some(cstr.to_string_lossy().into_owned())
    }

    unsafe fn cf_data_to_utf8(ptr: CFTypeRef) -> Option<String> {
        if ptr.is_null() || unsafe { CFGetTypeID(ptr) != CFDataGetTypeID() } {
            return None;
        }
        let dref = ptr as CFDataRef;
        let len = unsafe { CFDataGetLength(dref) };
        if len <= 0 {
            return Some(String::new());
        }
        let bytes_ptr = unsafe { CFDataGetBytePtr(dref) };
        if bytes_ptr.is_null() {
            return None;
        }
        let slice = unsafe { std::slice::from_raw_parts(bytes_ptr, len as usize) };
        String::from_utf8(slice.to_vec()).ok()
    }

    unsafe fn for_each_result_dict(result: CFTypeRef, mut f: impl FnMut(CFDictionaryRef)) {
        if result.is_null() {
            return;
        }
        let tid = unsafe { CFGetTypeID(result) };
        if tid == unsafe { CFArrayGetTypeID() } {
            let arr = result as CFArrayRef;
            let count = unsafe { CFArrayGetCount(arr) };
            for i in 0..count {
                let item = unsafe { CFArrayGetValueAtIndex(arr, i) };
                if !item.is_null() && unsafe { CFGetTypeID(item) == CFDictionaryGetTypeID() } {
                    f(item as CFDictionaryRef);
                }
            }
        } else if tid == unsafe { CFDictionaryGetTypeID() } {
            f(result as CFDictionaryRef);
        }
    }

    fn query_accounts_metadata(host: &str, data_protection: bool) -> Vec<SavedAccountHint> {
        let cf_host = CFString::new(host);
        let cf_true = CFBoolean::true_value();
        let mut pairs: Vec<(CFTypeRef, CFTypeRef)> = unsafe {
            vec![
                (kSecClass, kSecClassInternetPassword),
                (kSecAttrServer, cf_host.as_CFTypeRef()),
                (kSecReturnAttributes, cf_true.as_CFTypeRef()),
                (kSecMatchLimit, kSecMatchLimitAll),
                (kSecUseAuthenticationUI, kSecUseAuthenticationUISkip),
            ]
        };
        if data_protection {
            pairs.push((
                unsafe { kSecUseDataProtectionKeychain },
                cf_true.as_CFTypeRef(),
            ));
        }
        let query = make_cf_dict(&pairs);
        if query.0.is_null() {
            return Vec::new();
        }
        let mut raw_result: CFTypeRef = ptr::null();
        let status = unsafe { SecItemCopyMatching(query.0.cast(), &mut raw_result) };
        let _owned_result = OwnedCf(raw_result);
        if status != ERR_SEC_SUCCESS || raw_result.is_null() {
            return Vec::new();
        }
        let mut out = Vec::new();
        unsafe {
            for_each_result_dict(raw_result, |dict| {
                let srvr = cf_string_to_rust(CFDictionaryGetValue(dict, kSecAttrServer))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| host.to_owned());
                let acct = cf_string_to_rust(CFDictionaryGetValue(dict, kSecAttrAccount))
                    .unwrap_or_default();
                if !data_protection {
                    let label = cf_string_to_rust(CFDictionaryGetValue(dict, kSecAttrLabel));
                    let desc = cf_string_to_rust(CFDictionaryGetValue(dict, kSecAttrDescription));
                    let comment = cf_string_to_rust(CFDictionaryGetValue(dict, kSecAttrComment));
                    if super::is_likely_git_cli_keychain_entry(
                        &srvr,
                        label.as_deref(),
                        desc.as_deref(),
                        comment.as_deref(),
                    ) {
                        return;
                    }
                }
                out.push(SavedAccountHint {
                    host: srvr,
                    username: acct,
                    manager: PasswordManagerKind::MacOsKeychain,
                });
            });
        }
        out
    }

    /// Reads matching macOS Keychain internet-password metadata without touching secrets
    /// or showing any authorization prompt (<1ms). Prefers the modern Data Protection
    /// Keychain and skips legacy `git-credential-osxkeychain` CLI token entries.
    pub fn list_internet_accounts_metadata(host: &str) -> Vec<SavedAccountHint> {
        let mut out = Vec::new();
        let mut seen: HashSet<(String, String)> = HashSet::new();
        for data_protection in [true, false] {
            for hint in query_accounts_metadata(host, data_protection) {
                let key = (hint.host.clone(), hint.username.clone());
                if seen.insert(key) {
                    out.push(hint);
                }
            }
        }
        out
    }

    fn unlock_credentials_in_store(
        host: &str,
        data_protection: bool,
        la_ctx: Option<&AuthenticatedLaContext>,
    ) -> Vec<StoredCredential> {
        let hints = query_accounts_metadata(host, data_protection);
        let cf_true = CFBoolean::true_value();
        let mut out = Vec::with_capacity(hints.len());
        for hint in hints {
            let cf_host = CFString::new(&hint.host);
            let cf_user = CFString::new(&hint.username);
            let mut pairs: Vec<(CFTypeRef, CFTypeRef)> = unsafe {
                vec![
                    (kSecClass, kSecClassInternetPassword),
                    (kSecAttrServer, cf_host.as_CFTypeRef()),
                    (kSecAttrAccount, cf_user.as_CFTypeRef()),
                    (kSecReturnData, cf_true.as_CFTypeRef()),
                    (kSecMatchLimit, kSecMatchLimitOne),
                ]
            };
            if data_protection {
                pairs.push((
                    unsafe { kSecUseDataProtectionKeychain },
                    cf_true.as_CFTypeRef(),
                ));
            }
            if let Some(ctx) = la_ctx {
                pairs.push((unsafe { kSecUseAuthenticationContext }, ctx.as_ptr()));
            }
            let query = make_cf_dict(&pairs);
            if query.0.is_null() {
                continue;
            }
            let mut raw_result: CFTypeRef = ptr::null();
            let status = unsafe { SecItemCopyMatching(query.0.cast(), &mut raw_result) };
            let _owned_result = OwnedCf(raw_result);
            if status != ERR_SEC_SUCCESS || raw_result.is_null() {
                continue;
            }
            if let Some(password) = unsafe { cf_data_to_utf8(raw_result) }
                && !password.is_empty()
            {
                if !data_protection && super::is_cli_api_token_secret(&hint.host, &password) {
                    continue;
                }
                out.push(StoredCredential {
                    manager: PasswordManagerKind::MacOsKeychain,
                    host: hint.host,
                    username: hint.username,
                    password,
                    otp: None,
                });
            }
        }
        out
    }

    /// Reads matching macOS Keychain internet passwords directly in-process using the
    /// authenticated `LAContext` (`kSecUseAuthenticationContext`) when available.
    /// Prefers the Data Protection Keychain (native Touch ID, zero legacy "Allow" popup)
    /// and then falls back to filtered legacy `login.keychain-db` web logins.
    pub fn lookup_internet_credentials(
        host: &str,
        la_ctx: Option<&AuthenticatedLaContext>,
    ) -> Vec<StoredCredential> {
        let mut out = Vec::new();
        let mut seen: HashSet<(String, String)> = HashSet::new();
        for data_protection in [true, false] {
            for cred in unlock_credentials_in_store(host, data_protection, la_ctx) {
                let key = (cred.host.clone(), cred.username.clone());
                if seen.insert(key) {
                    out.push(cred);
                }
            }
        }
        out
    }

    fn save_legacy_internet_credential(
        host: &str,
        username: &str,
        password: &str,
    ) -> Result<(), String> {
        let cf_host = CFString::new(host);
        let cf_user = CFString::new(username);
        let cf_label = CFString::new(&format!("Solar ({host})"));
        let cf_desc = CFString::new("Web form password");
        let cf_data = CFData::from_buffer(password.as_bytes());
        let attrs = unsafe {
            make_cf_dict(&[
                (kSecClass, kSecClassInternetPassword),
                (kSecAttrServer, cf_host.as_CFTypeRef()),
                (kSecAttrAccount, cf_user.as_CFTypeRef()),
                (kSecAttrProtocol, kSecAttrProtocolHTTPS),
                (kSecAttrLabel, cf_label.as_CFTypeRef()),
                (kSecAttrDescription, cf_desc.as_CFTypeRef()),
                (kSecValueData, cf_data.as_CFTypeRef()),
            ])
        };
        if attrs.0.is_null() {
            return Err("Failed to allocate Keychain attributes.".to_owned());
        }
        let status = unsafe { SecItemAdd(attrs.0.cast(), ptr::null_mut()) };
        if status == ERR_SEC_SUCCESS {
            return Ok(());
        }
        if status == ERR_SEC_DUPLICATE_ITEM {
            let query = unsafe {
                make_cf_dict(&[
                    (kSecClass, kSecClassInternetPassword),
                    (kSecAttrServer, cf_host.as_CFTypeRef()),
                    (kSecAttrAccount, cf_user.as_CFTypeRef()),
                ])
            };
            let update = unsafe { make_cf_dict(&[(kSecValueData, cf_data.as_CFTypeRef())]) };
            let upd_status = unsafe { SecItemUpdate(query.0.cast(), update.0.cast()) };
            if upd_status == ERR_SEC_SUCCESS {
                return Ok(());
            }
            return Err(format!(
                "Keychain update failed for {host} (OSStatus {upd_status})."
            ));
        }
        Err(format!(
            "Keychain save failed for {host} (OSStatus {status})."
        ))
    }

    pub fn save_internet_credential(
        host: &str,
        username: &str,
        password: &str,
    ) -> Result<(), String> {
        let cf_host = CFString::new(host);
        let cf_user = CFString::new(username);
        let cf_label = CFString::new(&format!("Solar ({host})"));
        let cf_desc = CFString::new("Web form password");
        let cf_data = CFData::from_buffer(password.as_bytes());
        let cf_true = CFBoolean::true_value();
        let ac = create_touch_id_access_control();

        let mut pairs: Vec<(CFTypeRef, CFTypeRef)> = unsafe {
            vec![
                (kSecClass, kSecClassInternetPassword),
                (kSecUseDataProtectionKeychain, cf_true.as_CFTypeRef()),
                (kSecAttrServer, cf_host.as_CFTypeRef()),
                (kSecAttrAccount, cf_user.as_CFTypeRef()),
                (kSecAttrProtocol, kSecAttrProtocolHTTPS),
                (kSecAttrLabel, cf_label.as_CFTypeRef()),
                (kSecAttrDescription, cf_desc.as_CFTypeRef()),
                (kSecValueData, cf_data.as_CFTypeRef()),
            ]
        };
        if let Some(ref access_control) = ac {
            // Never also set kSecAttrAccessible when kSecAttrAccessControl is present (errSecParam).
            pairs.push((unsafe { kSecAttrAccessControl }, access_control.0));
        }
        let attrs = make_cf_dict(&pairs);
        if attrs.0.is_null() {
            return Err("Failed to allocate Keychain attributes.".to_owned());
        }
        let status = unsafe { SecItemAdd(attrs.0.cast(), ptr::null_mut()) };
        if status == ERR_SEC_SUCCESS {
            return Ok(());
        }
        if status == ERR_SEC_MISSING_ENTITLEMENT || status == ERR_SEC_NO_ACCESS_FOR_ITEM {
            return save_legacy_internet_credential(host, username, password);
        }
        if status == ERR_SEC_DUPLICATE_ITEM {
            let query = unsafe {
                make_cf_dict(&[
                    (kSecClass, kSecClassInternetPassword),
                    (kSecUseDataProtectionKeychain, cf_true.as_CFTypeRef()),
                    (kSecAttrServer, cf_host.as_CFTypeRef()),
                    (kSecAttrAccount, cf_user.as_CFTypeRef()),
                ])
            };
            let update = unsafe { make_cf_dict(&[(kSecValueData, cf_data.as_CFTypeRef())]) };
            let upd_status = unsafe { SecItemUpdate(query.0.cast(), update.0.cast()) };
            if upd_status == ERR_SEC_SUCCESS {
                return Ok(());
            }
            // UserPresence ACL can reject background updates; replace atomically.
            let _ = unsafe { SecItemDelete(query.0.cast()) };
            let readd_status = unsafe { SecItemAdd(attrs.0.cast(), ptr::null_mut()) };
            if readd_status == ERR_SEC_SUCCESS {
                return Ok(());
            }
            return Err(format!(
                "Keychain update failed for {host} (OSStatus {readd_status})."
            ));
        }
        Err(format!(
            "Keychain save failed for {host} (OSStatus {status})."
        ))
    }

    #[cfg(test)]
    pub fn delete_internet_credential(host: &str, username: &str) -> bool {
        let cf_host = CFString::new(host);
        let cf_user = CFString::new(username);
        let cf_true = CFBoolean::true_value();
        let dp_query = unsafe {
            make_cf_dict(&[
                (kSecClass, kSecClassInternetPassword),
                (kSecUseDataProtectionKeychain, cf_true.as_CFTypeRef()),
                (kSecAttrServer, cf_host.as_CFTypeRef()),
                (kSecAttrAccount, cf_user.as_CFTypeRef()),
            ])
        };
        let dp_status = unsafe { SecItemDelete(dp_query.0.cast()) };
        let dp_ok = matches!(
            dp_status,
            ERR_SEC_SUCCESS | ERR_SEC_ITEM_NOT_FOUND | ERR_SEC_MISSING_ENTITLEMENT
        );
        let legacy_query = unsafe {
            make_cf_dict(&[
                (kSecClass, kSecClassInternetPassword),
                (kSecAttrServer, cf_host.as_CFTypeRef()),
                (kSecAttrAccount, cf_user.as_CFTypeRef()),
            ])
        };
        let legacy_status = unsafe { SecItemDelete(legacy_query.0.cast()) };
        let legacy_ok = legacy_status == ERR_SEC_SUCCESS || legacy_status == ERR_SEC_ITEM_NOT_FOUND;
        dp_ok && legacy_ok
    }
}

#[cfg(target_os = "windows")]
mod windows_cred {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredEnumerateW,
        CredFree, CredWriteW,
    };

    use super::{PasswordManagerKind, SavedAccountHint, StoredCredential};

    const TARGET_PREFIX: &str = "Solar:https://";

    fn to_wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    unsafe fn from_wide_ptr(p: *mut u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        while unsafe { *p.add(len) } != 0 {
            len += 1;
        }
        let slice = unsafe { std::slice::from_raw_parts(p, len) };
        String::from_utf16_lossy(slice)
    }

    fn target_name(host: &str, username: &str) -> String {
        format!("{TARGET_PREFIX}{host}/{username}")
    }

    fn parse_target_name(target: &str) -> Option<(String, String)> {
        let rest = target.strip_prefix(TARGET_PREFIX)?;
        let (host, user) = rest.split_once('/')?;
        if host.is_empty() {
            return None;
        }
        Some((host.to_ascii_lowercase(), user.to_owned()))
    }

    pub fn save_internet_credential(
        host: &str,
        username: &str,
        password: &str,
    ) -> Result<(), String> {
        let target = to_wide_null(&target_name(host, username));
        let user = to_wide_null(username);
        let comment = to_wide_null(&format!("Solar ({host})"));
        let mut blob = password.as_bytes().to_vec();
        let cred = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_ptr() as *mut u16,
            Comment: comment.as_ptr() as *mut u16,
            LastWritten: unsafe { std::mem::zeroed() },
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: if blob.is_empty() {
                ptr::null_mut()
            } else {
                blob.as_mut_ptr()
            },
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: ptr::null_mut(),
            TargetAlias: ptr::null_mut(),
            UserName: user.as_ptr() as *mut u16,
        };
        let ok = unsafe { CredWriteW(&cred, 0) };
        if ok != 0 {
            Ok(())
        } else {
            Err("Windows Credential Manager rejected saving this login.".to_owned())
        }
    }

    pub fn list_internet_accounts_metadata(host: &str) -> Vec<SavedAccountHint> {
        let filter = to_wide_null(&format!("{TARGET_PREFIX}{host}/*"));
        let mut count = 0u32;
        let mut creds_ptr: *mut *mut CREDENTIALW = ptr::null_mut();
        let ok = unsafe { CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut creds_ptr) };
        if ok == 0 || creds_ptr.is_null() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let items = unsafe { std::slice::from_raw_parts(creds_ptr, count as usize) };
        for &ptr in items {
            if ptr.is_null() {
                continue;
            }
            let c = unsafe { &*ptr };
            let target = unsafe { from_wide_ptr(c.TargetName) };
            let fallback_user = unsafe { from_wide_ptr(c.UserName) };
            if let Some((h, parsed_user)) = parse_target_name(&target) {
                let username = if fallback_user.is_empty() {
                    parsed_user
                } else {
                    fallback_user
                };
                out.push(SavedAccountHint {
                    host: h,
                    username,
                    manager: PasswordManagerKind::WindowsCredentialManager,
                });
            }
        }
        unsafe { CredFree(creds_ptr.cast()) };
        out
    }

    pub fn lookup_internet_credentials(host: &str) -> Vec<StoredCredential> {
        let filter = to_wide_null(&format!("{TARGET_PREFIX}{host}/*"));
        let mut count = 0u32;
        let mut creds_ptr: *mut *mut CREDENTIALW = ptr::null_mut();
        let ok = unsafe { CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut creds_ptr) };
        if ok == 0 || creds_ptr.is_null() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let items = unsafe { std::slice::from_raw_parts(creds_ptr, count as usize) };
        for &ptr in items {
            if ptr.is_null() {
                continue;
            }
            let c = unsafe { &*ptr };
            let target = unsafe { from_wide_ptr(c.TargetName) };
            let fallback_user = unsafe { from_wide_ptr(c.UserName) };
            let password = if !c.CredentialBlob.is_null() && c.CredentialBlobSize > 0 {
                let bytes = unsafe {
                    std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize)
                };
                String::from_utf8_lossy(bytes).into_owned()
            } else {
                String::new()
            };
            if let Some((h, parsed_user)) = parse_target_name(&target) {
                let username = if fallback_user.is_empty() {
                    parsed_user
                } else {
                    fallback_user
                };
                out.push(StoredCredential {
                    manager: PasswordManagerKind::WindowsCredentialManager,
                    host: h,
                    username,
                    password,
                    otp: None,
                });
            }
        }
        unsafe { CredFree(creds_ptr.cast()) };
        out
    }

    #[allow(dead_code)]
    pub fn delete_internet_credential(host: &str, username: &str) -> bool {
        let target = to_wide_null(&target_name(host, username));
        unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) != 0 }
    }
}

#[cfg(any(target_os = "linux", test))]
mod linux_secret {
    #[cfg(target_os = "linux")]
    use std::io::Write;
    #[cfg(target_os = "linux")]
    use std::process::{Command, Stdio};
    #[cfg(target_os = "linux")]
    use std::time::{Duration, Instant};

    use super::{PasswordManagerKind, SavedAccountHint, StoredCredential};
    #[cfg(target_os = "linux")]
    use super::{find_cli_binary, run_command_with_timeout};

    pub fn parse_search_output(
        stdout: &str,
        fallback_host: &str,
    ) -> (Vec<SavedAccountHint>, Vec<StoredCredential>) {
        let mut hints = Vec::new();
        let mut creds = Vec::new();
        let mut cur_host: Option<String> = None;
        let mut cur_user: Option<String> = None;
        let mut cur_secret: Option<String> = None;

        let flush = |host: &mut Option<String>,
                     user: &mut Option<String>,
                     secret: &mut Option<String>,
                     hints: &mut Vec<SavedAccountHint>,
                     creds: &mut Vec<StoredCredential>| {
            if let Some(u) = user.take().filter(|s| !s.trim().is_empty()) {
                let h = host
                    .take()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| fallback_host.to_owned());
                hints.push(SavedAccountHint {
                    host: h.clone(),
                    username: u.clone(),
                    manager: PasswordManagerKind::LinuxSecretService,
                });
                if let Some(pw) = secret.take().filter(|s| !s.is_empty()) {
                    creds.push(StoredCredential {
                        manager: PasswordManagerKind::LinuxSecretService,
                        host: h,
                        username: u,
                        password: pw,
                        otp: None,
                    });
                }
            } else {
                *host = None;
                *secret = None;
            }
        };

        for raw_line in stdout.lines() {
            let line = raw_line.trim();
            if line.starts_with('[') && line.ends_with(']') {
                flush(&mut cur_host, &mut cur_user, &mut cur_secret, &mut hints, &mut creds);
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let key = k.trim();
                let val = v.trim();
                match key {
                    "attribute.host" => cur_host = Some(val.to_owned()),
                    "attribute.username" => cur_user = Some(val.to_owned()),
                    "secret" => cur_secret = Some(val.to_owned()),
                    _ => {}
                }
            }
        }
        flush(&mut cur_host, &mut cur_user, &mut cur_secret, &mut hints, &mut creds);
        (hints, creds)
    }

    #[cfg(target_os = "linux")]
    pub fn list_internet_accounts_metadata(host: &str) -> Vec<SavedAccountHint> {
        let Some(bin) = find_cli_binary("secret-tool") else {
            return Vec::new();
        };
        let Some((ok, stdout, _)) = run_command_with_timeout(
            &bin,
            &["search", "--all", "application", "solar", "host", host],
            Duration::from_secs(2),
        ) else {
            return Vec::new();
        };
        if !ok {
            return Vec::new();
        }
        parse_search_output(&stdout, host).0
    }

    #[cfg(target_os = "linux")]
    pub fn lookup_internet_credentials(host: &str) -> Vec<StoredCredential> {
        let Some(bin) = find_cli_binary("secret-tool") else {
            return Vec::new();
        };
        let Some((ok, stdout, _)) = run_command_with_timeout(
            &bin,
            &[
                "search",
                "--all",
                "--unlock",
                "application",
                "solar",
                "host",
                host,
            ],
            Duration::from_secs(6),
        ) else {
            return Vec::new();
        };
        if !ok {
            return Vec::new();
        }
        parse_search_output(&stdout, host).1
    }

    #[cfg(target_os = "linux")]
    pub fn save_internet_credential(
        host: &str,
        username: &str,
        password: &str,
    ) -> Result<(), String> {
        let bin = find_cli_binary("secret-tool").ok_or_else(|| {
            "Install `libsecret` (`secret-tool`) to save logins to Linux Secret Service.".to_owned()
        })?;
        let label = format!("Solar ({host})");
        let mut child = Command::new(&bin)
            .args([
                "store",
                "--label",
                &label,
                "application",
                "solar",
                "protocol",
                "https",
                "host",
                host,
                "username",
                username,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Could not launch secret-tool: {e}"))?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(password.as_bytes())
                .map_err(|e| format!("Failed writing secret to secret-tool: {e}"))?;
        }

        let start = Instant::now();
        let timeout = Duration::from_secs(10);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let out = child.wait_with_output().ok();
                    if status.success() {
                        return Ok(());
                    }
                    let stderr = out
                        .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_owned())
                        .unwrap_or_default();
                    return Err(if stderr.is_empty() {
                        format!("secret-tool store failed (exit {:?})", status.code())
                    } else {
                        stderr
                    });
                }
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err("Timed out waiting for Linux Secret Service unlock.".to_owned());
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("secret-tool failed: {e}"));
                }
            }
        }
    }
}

pub fn check_touch_id_availability() -> TouchIdAvailability {
    #[cfg(target_os = "macos")]
    {
        macos_auth::check_availability()
    }
    #[cfg(target_os = "windows")]
    {
        TouchIdAvailability {
            biometrics: false,
            device_owner: true,
        }
    }
    #[cfg(target_os = "linux")]
    {
        TouchIdAvailability {
            biometrics: false,
            device_owner: find_cli_binary("secret-tool").is_some(),
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        TouchIdAvailability {
            biometrics: false,
            device_owner: false,
        }
    }
}

pub fn authenticate_touch_id(reason: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        macos_auth::authenticate(reason)
    }
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        let _ = reason;
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = reason;
        Err("Biometric unlock is not available on this platform".to_owned())
    }
}

pub fn extract_host(raw_url: &str) -> Option<String> {
    let parsed = url::Url::parse(raw_url).ok()?;
    match parsed.scheme() {
        "http" | "https" => parsed.host_str().map(|h| h.to_ascii_lowercase()),
        _ => None,
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn is_git_hosting_domain(host: &str) -> bool {
    matches!(
        host.trim().to_ascii_lowercase().as_str(),
        "github.com" | "gitlab.com" | "bitbucket.org" | "gist.github.com" | "ssh.github.com"
    )
}

/// Returns `true` when a legacy `login.keychain-db` item on a Git hosting domain appears to
/// belong to `git-credential-osxkeychain` (e.g. `label="github.com"`, no description/comment)
/// rather than a browser-saved web login (`Solar (...)` or `"Web form password"`).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn is_likely_git_cli_keychain_entry(
    host: &str,
    label: Option<&str>,
    desc: Option<&str>,
    comment: Option<&str>,
) -> bool {
    if !is_git_hosting_domain(host) {
        return false;
    }
    if label.is_some_and(|l| l.trim().starts_with("Solar (")) {
        return false;
    }
    if desc.is_some_and(|d| {
        let lower = d.to_ascii_lowercase();
        lower.contains("web") || lower.contains("password")
    }) {
        return false;
    }
    if comment.is_some_and(|c| !c.trim().is_empty()) {
        return false;
    }
    true
}

/// Returns `true` when a legacy Keychain secret on a Git hosting domain is a CLI/API personal
/// access token rather than an interactive web login password.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn is_cli_api_token_secret(host: &str, secret: &str) -> bool {
    if !is_git_hosting_domain(host) {
        return false;
    }
    let s = secret.trim();
    s.starts_with("ghp_")
        || s.starts_with("gho_")
        || s.starts_with("ghu_")
        || s.starts_with("ghs_")
        || s.starts_with("ghr_")
        || s.starts_with("github_pat_")
        || s.starts_with("glpat-")
}

pub fn host_candidates(host: &str) -> Vec<String> {
    let clean = host.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    let mut push_unique = |s: String| {
        if !s.is_empty() && !out.contains(&s) {
            out.push(s);
        }
    };
    push_unique(clean.clone());
    if let Some(stripped) = clean.strip_prefix("www.") {
        push_unique(stripped.to_owned());
    }
    let parts: Vec<&str> = clean.split('.').collect();
    if parts.len() > 2 {
        let base = format!("{}.{}", parts[parts.len() - 2], parts[parts.len() - 1]);
        push_unique(base);
    }
    out
}

/// Returns host lookup candidates for a full URL, bridging Google/Gmail login domains
/// and `continue=` / `redirect_uri=` targets so saved logins match cleanly across redirects.
pub fn host_candidates_for_url(raw_url: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_unique = |s: String| {
        if !s.is_empty() && !out.contains(&s) {
            out.push(s);
        }
    };
    let Some(host) = extract_host(raw_url) else {
        return out;
    };
    for c in host_candidates(&host) {
        push_unique(c);
    }
    if matches!(
        host.as_str(),
        "accounts.google.com" | "mail.google.com" | "gmail.com" | "google.com"
    ) || host.ends_with(".google.com")
    {
        for alias in [
            "accounts.google.com",
            "google.com",
            "gmail.com",
            "mail.google.com",
        ] {
            push_unique(alias.to_owned());
        }
    }
    if let Ok(parsed) = url::Url::parse(raw_url) {
        for (k, v) in parsed.query_pairs() {
            if matches!(k.as_ref(), "continue" | "redirect_uri")
                && let Some(target_host) = extract_host(&v)
            {
                for c in host_candidates(&target_host) {
                    push_unique(c);
                }
            }
        }
    }
    out
}

fn find_cli_binary(name: &str) -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        let exe_name = if Path::new(name).extension().is_some() {
            name.to_owned()
        } else {
            format!("{name}.exe")
        };
        let mut extra: Vec<PathBuf> = Vec::new();
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            extra.push(
                PathBuf::from(&local)
                    .join("Microsoft")
                    .join("WinGet")
                    .join("Links")
                    .join(&exe_name),
            );
        }
        if let Ok(pf) = std::env::var("ProgramFiles") {
            extra.push(PathBuf::from(&pf).join("1Password CLI").join(&exe_name));
            extra.push(PathBuf::from(&pf).join("Bitwarden CLI").join(&exe_name));
        }
        if let Some(home) = dirs::home_dir() {
            extra.push(home.join(".local").join("bin").join(&exe_name));
        }
        for candidate in extra {
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
        if let Ok(path_var) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_var) {
                for cand in [&exe_name, name] {
                    let p = dir.join(cand);
                    if p.is_file() {
                        return Some(p.to_string_lossy().into_owned());
                    }
                }
            }
        }
        None
    }
    #[cfg(not(target_os = "windows"))]
    {
        let mut extra = vec![
            format!("/opt/homebrew/bin/{name}"),
            format!("/usr/local/bin/{name}"),
        ];
        if let Some(home) = dirs::home_dir() {
            extra.push(home.join(".local/bin").join(name).to_string_lossy().into_owned());
        }
        for candidate in extra {
            if Path::new(&candidate).is_file() {
                return Some(candidate);
            }
        }
        if let Ok(path_var) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let p = dir.join(name);
                if p.is_file() {
                    return Some(p.to_string_lossy().into_owned());
                }
            }
        }
        None
    }
}

pub fn is_onepassword_app_installed() -> bool {
    #[cfg(target_os = "macos")]
    {
        if Path::new("/Applications/1Password.app").exists() {
            return true;
        }
        return dirs::home_dir()
            .map(|h| h.join("Applications/1Password.app").exists())
            .unwrap_or(false);
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let p = PathBuf::from(local).join("1Password").join("app").join("8").join("1Password.exe");
            if p.exists() {
                return true;
            }
        }
        if let Ok(pf) = std::env::var("ProgramFiles") {
            let p = PathBuf::from(pf).join("1Password").join("app").join("8").join("1Password.exe");
            if p.exists() {
                return true;
            }
        }
        false
    }
    #[cfg(target_os = "linux")]
    {
        Path::new("/usr/bin/1password").is_file()
            || Path::new("/opt/1Password/1password").is_file()
            || find_cli_binary("1password").is_some()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        false
    }
}

pub fn is_onepassword_cli_installed() -> bool {
    find_cli_binary("op").is_some()
}

pub fn open_onepassword_app() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let status = Command::new("open").args(["-a", "1Password"]).status();
        return match status {
            Ok(s) if s.success() => Ok(()),
            Ok(s) => Err(format!("Could not open 1Password (exit {:?})", s.code())),
            Err(e) => Err(format!("Could not launch 1Password: {e}")),
        };
    }
    #[cfg(target_os = "windows")]
    {
        for (env_key, rel) in [
            ("LOCALAPPDATA", r"1Password\app\8\1Password.exe"),
            ("ProgramFiles", r"1Password\app\8\1Password.exe"),
        ] {
            if let Ok(root) = std::env::var(env_key) {
                let exe = PathBuf::from(root).join(rel);
                if exe.is_file() {
                    return Command::new(exe)
                        .spawn()
                        .map(|_| ())
                        .map_err(|e| format!("Could not launch 1Password: {e}"));
                }
            }
        }
        Err("1Password desktop app not found.".to_owned())
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(bin) = find_cli_binary("1password")
            .or_else(|| {
                Path::new("/opt/1Password/1password")
                    .is_file()
                    .then(|| "/opt/1Password/1password".to_owned())
            })
        {
            return Command::new(bin)
                .spawn()
                .map(|_| ())
                .map_err(|e| format!("Could not launch 1Password: {e}"));
        }
        Err("1Password desktop app not found.".to_owned())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        Err("Opening 1Password desktop is not supported on this platform.".to_owned())
    }
}

pub fn detect_available_managers() -> Vec<DetectedPasswordManager> {
    let op_bin = find_cli_binary("op");
    let op_app = is_onepassword_app_installed();
    let bw_bin = find_cli_binary("bw");
    let pass_bin = find_cli_binary("pass");
    let bw_unlocked = std::env::var("BW_SESSION")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false);

    #[cfg(target_os = "windows")]
    let os_vault = DetectedPasswordManager {
        kind: PasswordManagerKind::WindowsCredentialManager,
        available: true,
        detail: "DPAPI encrypted vault · Autofill & Save".to_owned(),
        binary_path: None,
    };
    #[cfg(target_os = "linux")]
    let os_vault = {
        let secret_tool = find_cli_binary("secret-tool");
        DetectedPasswordManager {
            kind: PasswordManagerKind::LinuxSecretService,
            available: secret_tool.is_some(),
            detail: if secret_tool.is_some() {
                "GNOME Keyring / KWallet Secret Service · Autofill & Save".to_owned()
            } else {
                "Install `libsecret` (`secret-tool`) for OS vault autofill & save".to_owned()
            },
            binary_path: secret_tool,
        }
    };
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let os_vault = {
        let security_path = Path::new("/usr/bin/security");
        DetectedPasswordManager {
            kind: PasswordManagerKind::MacOsKeychain,
            available: security_path.is_file(),
            detail: "Touch ID autofill & save".to_owned(),
            binary_path: security_path
                .is_file()
                .then(|| security_path.to_string_lossy().into_owned()),
        }
    };

    vec![
        os_vault,
        DetectedPasswordManager {
            kind: PasswordManagerKind::OnePasswordCli,
            available: op_bin.is_some() || op_app,
            detail: if op_bin.is_some() {
                if cfg!(target_os = "windows") {
                    "Windows Hello · Autofill, 2FA & Save".to_owned()
                } else {
                    "Touch ID · Autofill, 2FA & Save".to_owned()
                }
            } else if op_app {
                "Enable 1Password CLI for biometric autofill".to_owned()
            } else {
                "Autofill, 2FA & Save".to_owned()
            },
            binary_path: op_bin,
        },
        DetectedPasswordManager {
            kind: PasswordManagerKind::BitwardenCli,
            available: bw_bin.is_some(),
            detail: match (&bw_bin, bw_unlocked) {
                (Some(_), true) => "Unlocked via BW_SESSION · Ready".to_owned(),
                (Some(_), false) => "Set BW_SESSION to unlock autofill".to_owned(),
                (None, _) => "Not installed".to_owned(),
            },
            binary_path: bw_bin,
        },
        DetectedPasswordManager {
            kind: PasswordManagerKind::PassCli,
            available: pass_bin.is_some(),
            detail: if pass_bin.is_some() {
                "Reads ~/.password-store/<host>.gpg".to_owned()
            } else {
                "Not installed".to_owned()
            },
            binary_path: pass_bin,
        },
    ]
}

#[allow(dead_code)]
fn decode_hex_utf8(hex: &str) -> Option<String> {
    let trimmed = hex.trim();
    if trimmed.is_empty() || !trimmed.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(trimmed.len() / 2);
    for i in (0..trimmed.len()).step_by(2) {
        let byte = u8::from_str_radix(&trimmed[i..i + 2], 16).ok()?;
        bytes.push(byte);
    }
    String::from_utf8(bytes).ok()
}

#[allow(dead_code)]
fn unquote_security_value(raw: &str) -> String {
    let s = raw.trim();
    if let Some(inner) = s.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else {
                out.push(c);
            }
        }
        return out;
    }
    s.to_owned()
}

#[allow(dead_code)]
pub fn parse_security_internet_password(
    stdout: &str,
    stderr: &str,
    fallback_host: &str,
) -> Option<StoredCredential> {
    let mut username = String::new();
    let mut host = fallback_host.to_owned();
    for line in stdout.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("\"acct\"<blob>=") {
            username = unquote_security_value(rest);
        } else if let Some(rest) = t.strip_prefix("\"srvr\"<blob>=") {
            let parsed = unquote_security_value(rest);
            if !parsed.is_empty() {
                host = parsed;
            }
        }
    }

    let mut password = None;
    for line in stderr.lines().chain(stdout.lines()) {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("password:") {
            let val = rest.trim();
            if let Some(hex_part) = val.strip_prefix("0x") {
                let hex_digits = hex_part.split_whitespace().next().unwrap_or("");
                password = decode_hex_utf8(hex_digits);
            } else if val.starts_with('"') {
                password = Some(unquote_security_value(val));
            } else if !val.is_empty() {
                password = Some(val.to_owned());
            }
            if password.is_some() {
                break;
            }
        }
    }

    Some(StoredCredential {
        manager: PasswordManagerKind::MacOsKeychain,
        host,
        username,
        password: password?,
        otp: None,
    })
}

/// Parses metadata-only `security find-internet-password -s <host>` output (without `-g`).
/// Never touches or prompts for any secret password.
#[allow(dead_code)]
pub fn parse_security_metadata(stdout: &str, fallback_host: &str) -> Option<SavedAccountHint> {
    let mut username = String::new();
    let mut host = fallback_host.to_owned();
    let mut saw_inet = false;
    for line in stdout.lines() {
        let t = line.trim();
        if t.contains("class:") {
            saw_inet = true;
        } else if let Some(rest) = t.strip_prefix("\"acct\"<blob>=") {
            username = unquote_security_value(rest);
        } else if let Some(rest) = t.strip_prefix("\"srvr\"<blob>=") {
            let parsed = unquote_security_value(rest);
            if !parsed.is_empty() {
                host = parsed;
            }
        }
    }
    if !saw_inet && username.is_empty() {
        return None;
    }
    Some(SavedAccountHint {
        host,
        username,
        manager: PasswordManagerKind::MacOsKeychain,
    })
}

/// Lists saved OS vault account hints for `raw_url` WITHOUT unlocking secrets (<2ms).
pub fn list_saved_accounts_for_url(raw_url: &str) -> Vec<SavedAccountHint> {
    let mut results = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for candidate in host_candidates_for_url(raw_url) {
        #[cfg(target_os = "macos")]
        {
            for hint in macos_keychain::list_internet_accounts_metadata(&candidate) {
                let key = (hint.host.clone(), hint.username.clone());
                if seen.insert(key) {
                    results.push(hint);
                }
            }
        }
        #[cfg(target_os = "windows")]
        {
            for hint in windows_cred::list_internet_accounts_metadata(&candidate) {
                let key = (hint.host.clone(), hint.username.clone());
                if seen.insert(key) {
                    results.push(hint);
                }
            }
        }
        #[cfg(target_os = "linux")]
        {
            for hint in linux_secret::list_internet_accounts_metadata(&candidate) {
                let key = (hint.host.clone(), hint.username.clone());
                if seen.insert(key) {
                    results.push(hint);
                }
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = &candidate;
            let _ = &mut seen;
        }
    }
    results
}

fn run_command_with_timeout(
    bin: &str,
    args: &[&str],
    timeout: Duration,
) -> Option<(bool, String, String)> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().ok()?;

    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                let output = child.wait_with_output().ok()?;
                return Some((
                    output.status.success(),
                    String::from_utf8_lossy(&output.stdout).into_owned(),
                    String::from_utf8_lossy(&output.stderr).into_owned(),
                ));
            }
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

#[allow(dead_code)]
fn lookup_keychain_for_host(host: &str) -> Vec<StoredCredential> {
    let mut results = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for candidate in host_candidates(host) {
        #[cfg(target_os = "macos")]
        {
            for cred in macos_keychain::lookup_internet_credentials(&candidate, None) {
                let key = (cred.host.clone(), cred.username.clone());
                if seen.insert(key) {
                    results.push(cred);
                }
            }
        }
        #[cfg(target_os = "windows")]
        {
            for cred in windows_cred::lookup_internet_credentials(&candidate) {
                let key = (cred.host.clone(), cred.username.clone());
                if seen.insert(key) {
                    results.push(cred);
                }
            }
        }
        #[cfg(target_os = "linux")]
        {
            for cred in linux_secret::lookup_internet_credentials(&candidate) {
                let key = (cred.host.clone(), cred.username.clone());
                if seen.insert(key) {
                    results.push(cred);
                }
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = &candidate;
            let _ = &mut seen;
        }
    }
    results
}

pub fn save_keychain_credential(host: &str, username: &str, password: &str) -> Result<(), String> {
    let clean_host = host.trim();
    let clean_user = username.trim();
    if clean_host.is_empty() {
        return Err("Open an http/https site first to save a login.".to_owned());
    }
    if clean_user.is_empty() {
        return Err("Enter a username or email address.".to_owned());
    }
    if password.is_empty() {
        return Err("Enter a password to save.".to_owned());
    }

    #[cfg(target_os = "macos")]
    {
        macos_keychain::save_internet_credential(clean_host, clean_user, password)
    }
    #[cfg(target_os = "windows")]
    {
        windows_cred::save_internet_credential(clean_host, clean_user, password)
    }
    #[cfg(target_os = "linux")]
    {
        linux_secret::save_internet_credential(clean_host, clean_user, password)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        Err("OS credential storage is not available on this platform.".to_owned())
    }
}

fn lookup_1password_for_host(op_bin: &str, host: &str) -> Vec<StoredCredential> {
    let candidates = host_candidates(host);
    let Some((ok, stdout, _)) = run_command_with_timeout(
        op_bin,
        &["item", "list", "--categories", "login", "--format", "json"],
        Duration::from_secs(6),
    ) else {
        return Vec::new();
    };
    if !ok {
        return Vec::new();
    }
    let Ok(items) = serde_json::from_str::<Vec<Value>>(&stdout) else {
        return Vec::new();
    };
    let mut results = Vec::new();
    for item in items {
        if results.len() >= 5 {
            break;
        }
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        let url_matched = item
            .get("urls")
            .and_then(Value::as_array)
            .map(|urls| {
                urls.iter().any(|u| {
                    u.get("href")
                        .and_then(Value::as_str)
                        .map(|href| {
                            let lower = href.to_ascii_lowercase();
                            candidates.iter().any(|c| lower.contains(c))
                        })
                        .unwrap_or(false)
                })
            })
            .unwrap_or(false);
        if !url_matched {
            continue;
        }
        let Some((get_ok, get_out, _)) = run_command_with_timeout(
            op_bin,
            &[
                "item",
                "get",
                id,
                "--fields",
                "label=username,label=password",
                "--format",
                "json",
            ],
            Duration::from_secs(6),
        ) else {
            continue;
        };
        if !get_ok {
            continue;
        }
        let Ok(fields) = serde_json::from_str::<Vec<Value>>(&get_out) else {
            continue;
        };
        let mut username = String::new();
        let mut password = String::new();
        for f in fields {
            let label = f
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let val = f.get("value").and_then(Value::as_str).unwrap_or("");
            if label == "username" {
                username = val.to_owned();
            } else if label == "password" {
                password = val.to_owned();
            }
        }
        if !password.is_empty() {
            let otp = run_command_with_timeout(
                op_bin,
                &["item", "get", id, "--otp"],
                Duration::from_secs(2),
            )
            .and_then(|(ok, out, _)| {
                let code = out.trim();
                (ok && (6..=8).contains(&code.len()) && code.chars().all(|c| c.is_ascii_digit()))
                    .then(|| code.to_owned())
            });
            results.push(StoredCredential {
                manager: PasswordManagerKind::OnePasswordCli,
                host: host.to_owned(),
                username,
                password,
                otp,
            });
        }
    }
    results
}

fn lookup_bitwarden_for_host(bw_bin: &str, host: &str) -> Vec<StoredCredential> {
    let has_session = std::env::var("BW_SESSION")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false);
    if !has_session {
        return Vec::new();
    }
    let Some((ok, stdout, _)) = run_command_with_timeout(
        bw_bin,
        &["list", "items", "--url", host],
        Duration::from_secs(6),
    ) else {
        return Vec::new();
    };
    if !ok {
        return Vec::new();
    }
    let Ok(items) = serde_json::from_str::<Vec<Value>>(&stdout) else {
        return Vec::new();
    };
    items
        .into_iter()
        .take(5)
        .filter_map(|item| {
            let login = item.get("login")?;
            let password = login.get("password").and_then(Value::as_str)?.to_owned();
            if password.is_empty() {
                return None;
            }
            let username = login
                .get("username")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            Some(StoredCredential {
                manager: PasswordManagerKind::BitwardenCli,
                host: host.to_owned(),
                username,
                password,
                otp: None,
            })
        })
        .collect()
}

fn pass_store_dir() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("PASSWORD_STORE_DIR")
        && !custom.trim().is_empty()
    {
        return Some(PathBuf::from(custom));
    }
    dirs::home_dir().map(|h| h.join(".password-store"))
}

fn lookup_pass_for_host(pass_bin: &str, host: &str) -> Vec<StoredCredential> {
    let Some(store) = pass_store_dir() else {
        return Vec::new();
    };
    let mut results = Vec::new();
    for candidate in host_candidates(host) {
        if !store.join(format!("{candidate}.gpg")).is_file() {
            continue;
        }
        let Some((ok, stdout, _)) =
            run_command_with_timeout(pass_bin, &["show", &candidate], Duration::from_secs(6))
        else {
            continue;
        };
        if !ok {
            continue;
        }
        let mut lines = stdout.lines();
        let Some(password) = lines.next().map(str::to_owned) else {
            continue;
        };
        if password.is_empty() {
            continue;
        }
        let mut username = String::new();
        for line in lines {
            let lower = line.to_ascii_lowercase();
            for prefix in ["user:", "username:", "login:", "email:"] {
                if lower.starts_with(prefix) {
                    username = line[prefix.len()..].trim().to_owned();
                    break;
                }
            }
            if !username.is_empty() {
                break;
            }
        }
        results.push(StoredCredential {
            manager: PasswordManagerKind::PassCli,
            host: candidate,
            username,
            password,
            otp: None,
        });
    }
    results
}

/// Aggregates credentials for `host` across macOS Keychain and any installed CLI password managers.
/// Callers must gate this behind `authenticate_touch_id` first.
#[allow(dead_code)]
pub fn lookup_credentials_for_host(host: &str) -> Vec<StoredCredential> {
    let mut all = lookup_keychain_for_host(host);
    if let Some(op_bin) = find_cli_binary("op") {
        all.extend(lookup_1password_for_host(&op_bin, host));
    }
    if let Some(bw_bin) = find_cli_binary("bw") {
        all.extend(lookup_bitwarden_for_host(&bw_bin, host));
    }
    if let Some(pass_bin) = find_cli_binary("pass") {
        all.extend(lookup_pass_for_host(&pass_bin, host));
    }
    all
}

/// Aggregates credentials across all related host candidates for `raw_url`
/// (e.g. `accounts.google.com`, `google.com`, `gmail.com`, `mail.google.com`).
#[allow(dead_code)]
pub fn lookup_credentials_for_url(raw_url: &str) -> Vec<StoredCredential> {
    let mut results = Vec::new();
    let mut seen: HashSet<(String, String, String)> = HashSet::new();
    for candidate in host_candidates_for_url(raw_url) {
        for cred in lookup_credentials_for_host(&candidate) {
            let key = (
                cred.manager.label().to_owned(),
                cred.host.clone(),
                cred.username.clone(),
            );
            if seen.insert(key) {
                results.push(cred);
            }
        }
    }
    results
}

/// Evaluates Touch ID once and immediately queries macOS Keychain in-process using
/// `kSecUseAuthenticationContext` (plus any installed CLI password managers).
pub fn unlock_and_lookup_credentials_for_url(
    raw_url: &str,
    reason: &str,
) -> Result<Vec<StoredCredential>, String> {
    #[cfg(target_os = "macos")]
    {
        let la_ctx = macos_auth::authenticate_and_return_context(reason)?;
        let mut results = Vec::new();
        let mut seen: HashSet<(String, String, String)> = HashSet::new();
        for candidate in host_candidates_for_url(raw_url) {
            for cred in macos_keychain::lookup_internet_credentials(&candidate, Some(&la_ctx)) {
                let key = (
                    cred.manager.label().to_owned(),
                    cred.host.clone(),
                    cred.username.clone(),
                );
                if seen.insert(key) {
                    results.push(cred);
                }
            }
            if let Some(op_bin) = find_cli_binary("op") {
                for cred in lookup_1password_for_host(&op_bin, &candidate) {
                    let key = (
                        cred.manager.label().to_owned(),
                        cred.host.clone(),
                        cred.username.clone(),
                    );
                    if seen.insert(key) {
                        results.push(cred);
                    }
                }
            }
            if let Some(bw_bin) = find_cli_binary("bw") {
                for cred in lookup_bitwarden_for_host(&bw_bin, &candidate) {
                    let key = (
                        cred.manager.label().to_owned(),
                        cred.host.clone(),
                        cred.username.clone(),
                    );
                    if seen.insert(key) {
                        results.push(cred);
                    }
                }
            }
            if let Some(pass_bin) = find_cli_binary("pass") {
                for cred in lookup_pass_for_host(&pass_bin, &candidate) {
                    let key = (
                        cred.manager.label().to_owned(),
                        cred.host.clone(),
                        cred.username.clone(),
                    );
                    if seen.insert(key) {
                        results.push(cred);
                    }
                }
            }
        }
        Ok(results)
    }
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        let _ = reason;
        let mut results = Vec::new();
        let mut seen: HashSet<(String, String, String)> = HashSet::new();
        for candidate in host_candidates_for_url(raw_url) {
            #[cfg(target_os = "windows")]
            let os_creds = windows_cred::lookup_internet_credentials(&candidate);
            #[cfg(target_os = "linux")]
            let os_creds = linux_secret::lookup_internet_credentials(&candidate);
            for cred in os_creds {
                let key = (
                    cred.manager.label().to_owned(),
                    cred.host.clone(),
                    cred.username.clone(),
                );
                if seen.insert(key) {
                    results.push(cred);
                }
            }
            if let Some(op_bin) = find_cli_binary("op") {
                for cred in lookup_1password_for_host(&op_bin, &candidate) {
                    let key = (
                        cred.manager.label().to_owned(),
                        cred.host.clone(),
                        cred.username.clone(),
                    );
                    if seen.insert(key) {
                        results.push(cred);
                    }
                }
            }
            if let Some(bw_bin) = find_cli_binary("bw") {
                for cred in lookup_bitwarden_for_host(&bw_bin, &candidate) {
                    let key = (
                        cred.manager.label().to_owned(),
                        cred.host.clone(),
                        cred.username.clone(),
                    );
                    if seen.insert(key) {
                        results.push(cred);
                    }
                }
            }
            if let Some(pass_bin) = find_cli_binary("pass") {
                for cred in lookup_pass_for_host(&pass_bin, &candidate) {
                    let key = (
                        cred.manager.label().to_owned(),
                        cred.host.clone(),
                        cred.username.clone(),
                    );
                    if seen.insert(key) {
                        results.push(cred);
                    }
                }
            }
        }
        Ok(results)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = raw_url;
        let _ = reason;
        Err("OS credential unlock is not available on this platform.".to_owned())
    }
}

/// Queries 1Password CLI directly so 1Password Desktop handles its own native Touch ID
/// biometric prompt (avoiding a double Touch ID prompt).
pub fn lookup_onepassword_only_for_url(raw_url: &str) -> Result<Vec<StoredCredential>, String> {
    let op_bin = find_cli_binary("op")
        .ok_or_else(|| "Install 1Password CLI (`op`) and enable Touch ID integration in 1Password Settings → Developer.".to_owned())?;
    let mut results = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for candidate in host_candidates_for_url(raw_url) {
        for cred in lookup_1password_for_host(&op_bin, &candidate) {
            let key = (cred.host.clone(), cred.username.clone());
            if seen.insert(key) {
                results.push(cred);
            }
        }
    }
    Ok(results)
}

/// Saves a login directly to 1Password via `op item create --template -`, piping JSON over stdin
/// so passwords never appear in process argv.
pub fn save_onepassword_credential(
    host: &str,
    username: &str,
    password: &str,
) -> Result<(), String> {
    use std::io::Write;
    let clean_host = host.trim();
    let clean_user = username.trim();
    if clean_host.is_empty() {
        return Err("Open an http/https site first to save a login.".to_owned());
    }
    if password.is_empty() {
        return Err("Enter a password to save.".to_owned());
    }
    let op_bin = find_cli_binary("op")
        .ok_or_else(|| "1Password CLI (`op`) is not installed.".to_owned())?;
    let payload = serde_json::json!({
        "title": clean_host,
        "category": "LOGIN",
        "urls": [{ "primary": true, "href": format!("https://{clean_host}") }],
        "fields": [
            { "id": "username", "type": "STRING", "purpose": "USERNAME", "label": "username", "value": clean_user },
            { "id": "password", "type": "CONCEALED", "purpose": "PASSWORD", "label": "password", "value": password }
        ]
    });
    let json_bytes = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    let mut child = Command::new(op_bin)
        .args(["item", "create", "--template", "-", "--format", "json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to invoke 1Password CLI: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&json_bytes)
            .map_err(|e| format!("Failed to send credential to 1Password CLI: {e}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("1Password CLI save failed: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(if stderr.is_empty() {
            format!("1Password save failed (exit {:?})", output.status.code())
        } else {
            stderr
        })
    }
}

/// Generates an Apple-style high-entropy password (`xxxx-xxxx-xxxx-xxxx`) with
/// guaranteed uppercase, lowercase, and digit characters.
pub fn generate_strong_password() -> String {
    const LOWER: &[u8] = b"abcdefghjkmnpqrstuvwxyz";
    const UPPER: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
    const DIGITS: &[u8] = b"23456789";
    const ALL: &[u8] = b"abcdefghjkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let b = *uuid::Uuid::new_v4().as_bytes();
    let mut chars = [b'a'; 16];
    for i in 0..16 {
        chars[i] = ALL[b[i] as usize % ALL.len()];
    }
    // Guarantee at least one uppercase, one lowercase, and one digit.
    chars[(b[0] as usize) % 4] = UPPER[b[1] as usize % UPPER.len()];
    chars[4 + ((b[2] as usize) % 4)] = LOWER[b[3] as usize % LOWER.len()];
    chars[8 + ((b[4] as usize) % 4)] = DIGITS[b[5] as usize % DIGITS.len()];
    format!(
        "{}-{}-{}-{}",
        std::str::from_utf8(&chars[0..4]).unwrap_or("aaaa"),
        std::str::from_utf8(&chars[4..8]).unwrap_or("bbbb"),
        std::str::from_utf8(&chars[8..12]).unwrap_or("2222"),
        std::str::from_utf8(&chars[12..16]).unwrap_or("cccc"),
    )
}

pub fn build_fill_otp_js(code: &str) -> String {
    let code_json = serde_json::to_string(code.trim()).unwrap_or_else(|_| "\"\"".to_owned());
    format!(
        r#"(() => {{
  const code = {code_json}.replace(/\s+/g, '');
  const setVal = (el, val) => {{
    const desc = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');
    if (desc && desc.set) desc.set.call(el, val);
    else el.value = val;
    el.dispatchEvent(new Event('input', {{ bubbles: true }}));
    el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  }};
  const vis = (el) => {{
    if (!el || el.disabled || el.readOnly) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  }};
  const active = document.activeElement;
  if (active && active.tagName === 'INPUT' && vis(active) && (active.maxLength < 0 || active.maxLength >= code.length)) {{
    setVal(active, code);
    return JSON.stringify({{ filled: true, count: 1 }});
  }}
  const single = Array.from(document.querySelectorAll('input[autocomplete="one-time-code"], input[name*="otp" i], input[id*="otp" i], input[name*="totp" i], input[name*="2fa" i], input[name*="code" i]')).find(vis);
  if (single && (single.maxLength < 0 || single.maxLength >= code.length)) {{
    setVal(single, code);
    single.focus();
    return JSON.stringify({{ filled: true, count: 1 }});
  }}
  const boxes = Array.from(document.querySelectorAll('input[maxlength="1"]')).filter(vis);
  if (boxes.length >= code.length) {{
    for (let i = 0; i < code.length; i++) setVal(boxes[i], code[i]);
    boxes[code.length - 1].focus();
    return JSON.stringify({{ filled: true, count: code.length }});
  }}
  return JSON.stringify({{ filled: false, count: 0 }});
}})()"#
    )
}

pub fn build_fill_generated_password_js(password: &str) -> String {
    let pass_json = serde_json::to_string(password).unwrap_or_else(|_| "\"\"".to_owned());
    format!(
        r#"(() => {{
  const p = {pass_json};
  const setVal = (el, val) => {{
    const desc = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');
    if (desc && desc.set) desc.set.call(el, val);
    else el.value = val;
    el.dispatchEvent(new Event('input', {{ bubbles: true }}));
    el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  }};
  const vis = (el) => {{
    if (!el || el.disabled || el.readOnly) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  }};
  const pws = Array.from(document.querySelectorAll('input[type="password"], input[autocomplete*="password"]')).filter(vis);
  let filled = 0;
  for (const el of pws.slice(0, 2)) {{
    setVal(el, p);
    filled++;
  }}
  if (pws[0]) pws[0].focus();
  return JSON.stringify({{ filled }});
}})()"#
    )
}

/// Self-installing CSP-safe CDP script that detects visible login forms, focused field geometry
/// (for Safari-style inline autofill popovers), OTP/new-password fields, and submitted credentials.
/// Passwords live strictly inside an in-memory closure queue and are wiped immediately on drain.
pub fn login_detector_poll_js() -> &'static str {
    r#"(() => {
  if (!window.__solarAuthDrain || !window.__solarAuthV2) {
    window.__solarAuthV2 = true;
    const queue = [];
    let lastFormKey = '';
    let lastPass = '';
    let lastUser = '';
    let lastDraftKey = '';
    let emittedPass = '';
    let timer = null;
    let scrollTimer = null;

    const getSavedUser = () => {
      try { return sessionStorage.getItem('__solar_last_user') || ''; } catch (_) { return ''; }
    };
    const saveUser = (u) => {
      if (!u) return;
      lastUser = u;
      try { sessionStorage.setItem('__solar_last_user', u); } catch (_) {}
    };
    const vis = (el) => {
      if (!el || el.disabled || el.readOnly) return false;
      const r = el.getBoundingClientRect();
      const s = window.getComputedStyle(el);
      return r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && s.display !== 'none';
    };
    const classifyField = (el) => {
      if (!el || el.tagName !== 'INPUT' || !vis(el)) return null;
      const ac = (el.autocomplete || '').toLowerCase();
      const hay = `${el.type || ''} ${el.name || ''} ${el.id || ''} ${ac} ${el.placeholder || ''}`.toLowerCase();
      if (ac === 'one-time-code' || hay.includes('otp') || hay.includes('totp') || hay.includes('2fa') || hay.includes('verification') || hay.includes('passcode') || (el.maxLength === 6 && (el.inputMode === 'numeric' || el.type === 'tel' || el.type === 'number'))) {
        return 'otp';
      }
      if (el.type === 'password' || ac.includes('password')) {
        if (ac.includes('new-password') || hay.includes('new-password') || hay.includes('confirm') || hay.includes('signup') || hay.includes('register')) {
          return 'new_password';
        }
        return 'password';
      }
      if (hay.includes('search') || hay.includes('query')) return null;
      if (el.id === 'identifierId' || el.type === 'email' || hay.includes('identifier') || hay.includes('email') || hay.includes('user') || hay.includes('login')) {
        return 'username';
      }
      return null;
    };
    const rectOf = (el) => {
      const r = el.getBoundingClientRect();
      return { x: Math.round(r.left), y: Math.round(r.top), width: Math.round(r.width), height: Math.round(r.height) };
    };
    const findInputs = () => {
      const pws = Array.from(document.querySelectorAll('input[type="password"], input[autocomplete*="password"]')).filter(vis);
      const users = Array.from(document.querySelectorAll('#identifierId, input[name="identifier"], input[type="email"], input[autocomplete*="username"], input[autocomplete*="email"], input[type="text"], input:not([type])')).filter((el) => classifyField(el) === 'username');
      return { userEl: users[0] || null, passEl: pws[0] || null };
    };
    const checkForm = () => {
      const { userEl, passEl } = findInputs();
      const hasUser = Boolean(userEl);
      const hasPass = Boolean(passEl);
      if (userEl && userEl.value && userEl.value.trim()) saveUser(userEl.value.trim());
      if (passEl && passEl.value) lastPass = passEl.value;
      if (!hasUser && !hasPass) return;
      const key = `${location.href}|${hasUser}|${hasPass}`;
      if (key === lastFormKey) return;
      lastFormKey = key;
      queue.push({
        kind: 'form_detected',
        host: location.hostname.toLowerCase(),
        url: location.href,
        hasUser,
        hasPass,
        username: (userEl && userEl.value) ? userEl.value.trim() : getSavedUser(),
        password: ''
      });
    };
    const emitSubmit = () => {
      const { userEl, passEl } = findInputs();
      if (userEl && userEl.value && userEl.value.trim()) saveUser(userEl.value.trim());
      const pw = (passEl && passEl.value) ? passEl.value : lastPass;
      if (!pw || pw === emittedPass) return;
      emittedPass = pw;
      const u = (userEl && userEl.value && userEl.value.trim()) ? userEl.value.trim() : (lastUser || getSavedUser());
      lastPass = '';
      queue.push({
        kind: 'credentials_submitted',
        host: location.hostname.toLowerCase(),
        url: location.href,
        hasUser: Boolean(userEl),
        hasPass: Boolean(passEl),
        username: u,
        password: pw
      });
    };
    const emitDraft = (pw) => {
      if (!pw) return;
      const { userEl } = findInputs();
      if (userEl && userEl.value && userEl.value.trim()) saveUser(userEl.value.trim());
      const u = (userEl && userEl.value && userEl.value.trim()) ? userEl.value.trim() : (lastUser || getSavedUser());
      const dk = u + '\0' + pw;
      if (dk === lastDraftKey) return;
      lastDraftKey = dk;
      for (let i = queue.length - 1; i >= 0; i--) {
        if (queue[i].kind === 'draft_updated') queue.splice(i, 1);
      }
      queue.push({
        kind: 'draft_updated',
        host: location.hostname.toLowerCase(),
        url: location.href,
        hasUser: Boolean(userEl),
        hasPass: true,
        username: u,
        password: pw
      });
    };
    const emitFocus = (el) => {
      const fieldKind = classifyField(el);
      if (!fieldKind) return;
      const { userEl, passEl } = findInputs();
      for (let i = queue.length - 1; i >= 0; i--) {
        if (queue[i].kind === 'input_focused' || queue[i].kind === 'input_blurred') queue.splice(i, 1);
      }
      queue.push({
        kind: 'input_focused',
        host: location.hostname.toLowerCase(),
        url: location.href,
        hasUser: Boolean(userEl),
        hasPass: Boolean(passEl),
        username: (userEl && userEl.value) ? userEl.value.trim() : getSavedUser(),
        password: '',
        fieldKind,
        rect: rectOf(el)
      });
    };
    const emitBlur = () => {
      for (let i = queue.length - 1; i >= 0; i--) {
        if (queue[i].kind === 'input_blurred') queue.splice(i, 1);
      }
      queue.push({
        kind: 'input_blurred',
        host: location.hostname.toLowerCase(),
        url: location.href,
        hasUser: false,
        hasPass: false,
        username: '',
        password: ''
      });
    };
    const handleFieldEvent = (ev) => {
      const el = ev.target;
      if (!el || el.tagName !== 'INPUT') return;
      if (el.type === 'password') {
        lastPass = el.value || '';
        emitDraft(lastPass);
      } else if (classifyField(el) === 'username') {
        saveUser((el.value || '').trim());
        if (lastPass) emitDraft(lastPass);
      }
    };
    document.addEventListener('input', handleFieldEvent, true);
    document.addEventListener('change', handleFieldEvent, true);
    document.addEventListener('focusin', (ev) => emitFocus(ev.target), true);
    document.addEventListener('click', (ev) => {
      if (classifyField(ev.target)) emitFocus(ev.target);
      const btn = ev.target && ev.target.closest ? ev.target.closest('button, input[type="submit"], [role="button"]') : null;
      if (btn && lastPass) emitSubmit();
    }, true);
    document.addEventListener('focusout', (ev) => {
      if (!classifyField(ev.target)) return;
      if (ev.relatedTarget && classifyField(ev.relatedTarget)) return;
      emitBlur();
    }, true);
    document.addEventListener('scroll', () => {
      if (scrollTimer) return;
      scrollTimer = setTimeout(() => {
        scrollTimer = null;
        if (document.activeElement && classifyField(document.activeElement)) {
          emitBlur();
        }
      }, 80);
    }, true);
    document.addEventListener('submit', emitSubmit, true);
    document.addEventListener('keydown', (ev) => {
      if (ev.key === 'Escape') emitBlur();
      if (ev.key === 'Enter' && ev.target && ev.target.tagName === 'INPUT') {
        if (ev.target.type === 'password') emitSubmit();
        else if (ev.target.value) saveUser(ev.target.value.trim());
      }
    }, true);
    window.addEventListener('pagehide', emitSubmit, true);

    const observer = new MutationObserver(() => {
      if (timer) clearTimeout(timer);
      timer = setTimeout(checkForm, 250);
    });
    if (document.documentElement) {
      observer.observe(document.documentElement, { childList: true, subtree: true });
    }
    checkForm();
    if (document.activeElement && classifyField(document.activeElement)) {
      emitFocus(document.activeElement);
    }
    window.__solarAuthDrain = () => {
      checkForm();
      if (!queue.length) return '[]';
      const batch = queue.splice(0, queue.length);
      return JSON.stringify(batch);
    };
  }
  return window.__solarAuthDrain();
})()"#
}

pub fn parse_login_signals(val: &Value) -> Vec<DetectedLoginSignal> {
    let raw = match val {
        Value::String(s) => s,
        _ => return Vec::new(),
    };
    let Ok(items) = serde_json::from_str::<Vec<Value>>(raw) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|item| {
            let kind = match item.get("kind").and_then(Value::as_str)? {
                "form_detected" => LoginSignalKind::FormDetected,
                "input_focused" => LoginSignalKind::InputFocused,
                "input_blurred" => LoginSignalKind::InputBlurred,
                "draft_updated" => LoginSignalKind::DraftUpdated,
                "credentials_submitted" => LoginSignalKind::CredentialsSubmitted,
                _ => return None,
            };
            let host = item
                .get("host")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let url = item
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if host.is_empty() && url.is_empty() {
                return None;
            }
            let field_kind = match item.get("fieldKind").and_then(Value::as_str) {
                Some("username") => Some(LoginFieldKind::Username),
                Some("password") => Some(LoginFieldKind::Password),
                Some("new_password") => Some(LoginFieldKind::NewPassword),
                Some("otp") => Some(LoginFieldKind::Otp),
                _ => None,
            };
            let rect = item.get("rect").and_then(|r| {
                Some(InputRect {
                    x: r.get("x")?.as_f64()? as f32,
                    y: r.get("y")?.as_f64()? as f32,
                    width: r.get("width")?.as_f64()? as f32,
                    height: r.get("height")?.as_f64()? as f32,
                })
            });
            Some(DetectedLoginSignal {
                kind,
                host,
                url,
                has_user_input: item.get("hasUser").and_then(Value::as_bool).unwrap_or(false),
                has_pass_input: item.get("hasPass").and_then(Value::as_bool).unwrap_or(false),
                username: item
                    .get("username")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                password: item
                    .get("password")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                field_kind,
                rect,
            })
        })
        .collect()
}

/// Builds a DOM autofill script using React/framework-safe native input value setters.
/// Returns JSON `{ filledUser, filledPass }` and never echoes secrets.
pub fn build_autofill_js(username: &str, password: &str) -> String {
    let user_json = serde_json::to_string(username).unwrap_or_else(|_| "\"\"".to_owned());
    let pass_json = serde_json::to_string(password).unwrap_or_else(|_| "\"\"".to_owned());
    format!(
        r#"(() => {{
  const u = {user_json};
  const p = {pass_json};
  const vis = (el) => {{
    if (!el || el.disabled || el.readOnly) return false;
    const r = el.getBoundingClientRect();
    const s = window.getComputedStyle(el);
    return r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && s.display !== 'none';
  }};
  const setVal = (el, val) => {{
    const desc = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');
    if (desc && desc.set) desc.set.call(el, val);
    else el.value = val;
    el.dispatchEvent(new Event('input', {{ bubbles: true }}));
    el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  }};
  let filledPass = false;
  let filledUser = false;
  const pwInputs = Array.from(document.querySelectorAll('input[type="password"], input[autocomplete*="password"]')).filter(vis);
  const pw = pwInputs[0] || null;
  if (pw && p) {{
    setVal(pw, p);
    pw.focus();
    filledPass = true;
  }}
  const scope = (pw && pw.form) ? pw.form : document;
  const userCandidates = Array.from(scope.querySelectorAll('#identifierId, input[name="identifier"], input[type="email"], input[type="text"], input[autocomplete*="username"], input[autocomplete*="email"], input:not([type])')).filter(vis);
  const score = (el) => {{
    const hay = `${{el.type || ''}} ${{el.name || ''}} ${{el.id || ''}} ${{el.autocomplete || ''}} ${{el.placeholder || ''}}`.toLowerCase();
    let sc = 0;
    if (el.id === 'identifierId' || el.name === 'identifier') sc += 6;
    if (el.type === 'email') sc += 5;
    if (hay.includes('email') || hay.includes('user') || hay.includes('login') || hay.includes('account')) sc += 4;
    if (hay.includes('search') || hay.includes('query')) sc -= 10;
    return sc;
  }};
  userCandidates.sort((a, b) => score(b) - score(a));
  const userEl = userCandidates.find((el) => score(el) >= 0) || null;
  if (userEl && u) {{
    setVal(userEl, u);
    if (!filledPass) userEl.focus();
    filledUser = true;
  }}
  return JSON.stringify({{ filledUser, filledPass }});
}})()"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_host_handles_https_and_rejects_internal() {
        assert_eq!(
            extract_host("https://www.Amazon.com/ap/signin?foo=1"),
            Some("www.amazon.com".to_owned())
        );
        assert_eq!(
            extract_host("http://localhost:3000/login"),
            Some("localhost".to_owned())
        );
        assert_eq!(extract_host("solar://newtab"), None);
        assert_eq!(extract_host("data:text/html,<h1>Hi</h1>"), None);
        assert_eq!(
            host_candidates("signin.amazon.com"),
            vec!["signin.amazon.com", "amazon.com"]
        );
    }

    #[test]
    fn parse_security_internet_password_handles_quoted_and_hex() {
        let stdout_q = r#"
class: "inet"
attributes:
    "acct"<blob>="alice@example.com"
    "srvr"<blob>="example.com"
"#;
        let stderr_q = r#"password: "s3cr\"et!""#;
        let parsed_q =
            parse_security_internet_password(stdout_q, stderr_q, "fallback.test").unwrap();
        assert_eq!(parsed_q.host, "example.com");
        assert_eq!(parsed_q.username, "alice@example.com");
        assert_eq!(parsed_q.password, r#"s3cr"et!"#);

        let stderr_hex = "password: 0x7061737321  \"pass!\"";
        let parsed_hex =
            parse_security_internet_password(stdout_q, stderr_hex, "fallback.test").unwrap();
        assert_eq!(parsed_hex.password, "pass!");
    }

    #[test]
    fn build_autofill_js_escapes_special_chars_and_returns_status() {
        let js = build_autofill_js("a'b\"@test.com", "p\\a\"s$s\n1");
        assert!(js.contains(r#"const u = "a'b\"@test.com";"#));
        assert!(js.contains(r#"const p = "p\\a\"s$s\n1";"#));
        assert!(js.contains("filledUser, filledPass"));
    }

    #[test]
    fn detect_available_managers_includes_keychain() {
        let managers = detect_available_managers();
        #[cfg(target_os = "windows")]
        {
            let wc = managers
                .iter()
                .find(|m| m.kind == PasswordManagerKind::WindowsCredentialManager)
                .expect("windows credential manager entry present");
            assert!(wc.available);
        }
        #[cfg(target_os = "linux")]
        {
            let ls = managers
                .iter()
                .find(|m| m.kind == PasswordManagerKind::LinuxSecretService)
                .expect("linux secret service entry present");
            let _ = ls.available;
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            let kc = managers
                .iter()
                .find(|m| m.kind == PasswordManagerKind::MacOsKeychain)
                .expect("keychain entry present");
            #[cfg(target_os = "macos")]
            assert!(kc.available);
        }
        assert!(
            managers
                .iter()
                .any(|m| m.kind == PasswordManagerKind::OnePasswordCli)
        );
    }

    #[test]
    fn parse_linux_secret_tool_search_extracts_hints_and_credentials() {
        let sample = r#"[/org/freedesktop/secrets/collection/login/42]
label = Solar (github.com)
secret = s3cr3t-pw
attribute.application = solar
attribute.host = github.com
attribute.username = octocat
"#;
        let (hints, creds) = linux_secret::parse_search_output(sample, "fallback.invalid");
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].host, "github.com");
        assert_eq!(hints[0].username, "octocat");
        assert_eq!(hints[0].manager, PasswordManagerKind::LinuxSecretService);
        assert_eq!(creds.len(), 1);
        assert_eq!(creds[0].password, "s3cr3t-pw");
    }

    #[test]
    fn stored_credential_debug_redacts_password() {
        let cred = StoredCredential {
            manager: PasswordManagerKind::MacOsKeychain,
            host: "example.com".to_owned(),
            username: "alice".to_owned(),
            password: "super-secret-value".to_owned(),
            otp: Some("123456".to_owned()),
        };
        let dbg = format!("{cred:?}");
        assert!(dbg.contains("[REDACTED]"));
        assert!(!dbg.contains("super-secret-value"));
        assert!(!dbg.contains("123456"));
    }

    #[test]
    fn generate_strong_password_format_and_entropy() {
        let p1 = generate_strong_password();
        let p2 = generate_strong_password();
        assert_eq!(p1.len(), 19);
        assert_eq!(p1.split('-').count(), 4);
        assert!(p1.chars().any(|c| c.is_ascii_uppercase()));
        assert!(p1.chars().any(|c| c.is_ascii_lowercase()));
        assert!(p1.chars().any(|c| c.is_ascii_digit()));
        assert_ne!(p1, p2);
    }

    #[test]
    fn otp_and_generated_password_js_escape_cleanly() {
        let otp_js = build_fill_otp_js("482 910");
        assert!(otp_js.contains(r#""482 910""#));
        assert!(otp_js.contains("one-time-code"));
        let pw_js = build_fill_generated_password_js("Ab12-cd34\"ef56");
        assert!(pw_js.contains(r#"const p = "Ab12-cd34\"ef56";"#));
    }

    #[test]
    fn parse_login_signals_supports_field_kind_rect_and_blur() {
        let val = Value::String(
            r#"[
              {"kind":"input_focused","host":"github.com","url":"https://github.com/login","hasUser":true,"hasPass":true,"username":"octocat","password":"","fieldKind":"password","rect":{"x":120,"y":260,"width":280,"height":36}},
              {"kind":"input_focused","host":"github.com","url":"https://github.com/sessions/two-factor","hasUser":false,"hasPass":false,"username":"","password":"","fieldKind":"otp","rect":{"x":120,"y":210,"width":240,"height":40}},
              {"kind":"input_blurred","host":"github.com","url":"https://github.com/login","hasUser":false,"hasPass":false,"username":"","password":""}
            ]"#
            .to_owned(),
        );
        let signals = parse_login_signals(&val);
        assert_eq!(signals.len(), 3);
        assert_eq!(signals[0].field_kind, Some(LoginFieldKind::Password));
        assert_eq!(
            signals[0].rect,
            Some(InputRect {
                x: 120.0,
                y: 260.0,
                width: 280.0,
                height: 36.0
            })
        );
        assert_eq!(signals[1].field_kind, Some(LoginFieldKind::Otp));
        assert_eq!(signals[2].kind, LoginSignalKind::InputBlurred);
    }

    #[test]
    fn host_candidates_for_url_bridges_gmail_and_accounts_google() {
        let c = host_candidates_for_url(
            "https://accounts.google.com/v3/signin/identifier?service=mail&continue=https%3A%2F%2Fmail.google.com%2Fmail%2F",
        );
        assert!(c.contains(&"accounts.google.com".to_owned()));
        assert!(c.contains(&"google.com".to_owned()));
        assert!(c.contains(&"gmail.com".to_owned()));
        assert!(c.contains(&"mail.google.com".to_owned()));
    }

    #[test]
    fn parse_security_metadata_extracts_account_without_secret() {
        let stdout = r#"
class: "inet"
attributes:
    "acct"<blob>="ariel@gmail.com"
    "srvr"<blob>="accounts.google.com"
"#;
        let hint = parse_security_metadata(stdout, "fallback.test").unwrap();
        assert_eq!(hint.host, "accounts.google.com");
        assert_eq!(hint.username, "ariel@gmail.com");
        assert_eq!(hint.manager, PasswordManagerKind::MacOsKeychain);
    }

    #[test]
    fn parse_login_signals_parses_form_and_submission_and_redacts_debug() {
        let val = Value::String(
            r#"[
              {"kind":"form_detected","host":"accounts.google.com","url":"https://accounts.google.com/signin","hasUser":true,"hasPass":false,"username":"ariel@gmail.com","password":""},
              {"kind":"draft_updated","host":"127.0.0.1","url":"http://127.0.0.1:8080/login","hasUser":true,"hasPass":true,"username":"demo@test.local","password":"draft-secret-pw"},
              {"kind":"credentials_submitted","host":"127.0.0.1","url":"http://127.0.0.1:8080/login","hasUser":true,"hasPass":true,"username":"demo@test.local","password":"top-secret-pw"}
            ]"#
            .to_owned(),
        );
        let signals = parse_login_signals(&val);
        assert_eq!(signals.len(), 3);
        assert_eq!(signals[0].kind, LoginSignalKind::FormDetected);
        assert_eq!(signals[1].kind, LoginSignalKind::DraftUpdated);
        assert_eq!(signals[2].kind, LoginSignalKind::CredentialsSubmitted);
        assert_eq!(signals[2].username, "demo@test.local");
        let dbg = format!("{:?}", signals[2]);
        assert!(dbg.contains("[REDACTED]"));
        assert!(!dbg.contains("top-secret-pw"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_keychain_add_metadata_lookup_update_delete_roundtrip() {
        let host = format!("solar-test-{}.invalid", uuid::Uuid::new_v4().simple());
        let user = "smoke@solar.invalid";
        let _ = macos_keychain::delete_internet_credential(&host, user);

        save_keychain_credential(&host, user, "initial-pw-123").expect("save succeeds");
        let hints = list_saved_accounts_for_url(&format!("https://{host}/login"));
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].username, user);
        assert_eq!(hints[0].host, host);

        let creds = macos_keychain::lookup_internet_credentials(&host, None);
        assert_eq!(creds.len(), 1);
        assert_eq!(creds[0].password, "initial-pw-123");

        save_keychain_credential(&host, user, "updated-pw-456").expect("update succeeds");
        let updated = macos_keychain::lookup_internet_credentials(&host, None);
        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].password, "updated-pw-456");

        assert!(macos_keychain::delete_internet_credential(&host, user));
        assert!(
            list_saved_accounts_for_url(&format!("https://{host}/login")).is_empty(),
            "keychain test entry should be cleaned up"
        );
    }

    #[test]
    fn git_cli_keychain_entry_and_token_filters_skip_git_pats_but_keep_web_logins() {
        // Legacy git-credential-osxkeychain metadata on github.com should be filtered out.
        assert!(is_likely_git_cli_keychain_entry(
            "github.com",
            Some("github.com"),
            None,
            None
        ));
        assert!(is_likely_git_cli_keychain_entry(
            "gitlab.com",
            Some("gitlab.com"),
            Some(""),
            Some("   ")
        ));
        // Solar-saved and Safari-saved web logins must be preserved.
        assert!(!is_likely_git_cli_keychain_entry(
            "github.com",
            Some("Solar (github.com)"),
            None,
            None
        ));
        assert!(!is_likely_git_cli_keychain_entry(
            "github.com",
            Some("github.com"),
            Some("Web form password"),
            None
        ));
        assert!(!is_likely_git_cli_keychain_entry(
            "github.com",
            Some("github.com"),
            None,
            Some("Personal browser login")
        ));
        // Non-git hosts are never filtered.
        assert!(!is_likely_git_cli_keychain_entry(
            "example.com",
            Some("example.com"),
            None,
            None
        ));

        // API/PAT token prefixes on git hosts must be rejected; normal passwords pass.
        for tok in [
            "ghp_123456",
            "gho_abcdef",
            "ghu_xyz",
            "ghs_server",
            "ghr_refresh",
            "github_pat_999",
            "glpat-token",
        ] {
            assert!(is_cli_api_token_secret("github.com", tok), "should skip {tok}");
        }
        assert!(!is_cli_api_token_secret("github.com", "my-normal-web-password"));
        assert!(!is_cli_api_token_secret("example.com", "ghp_not_a_git_host"));
    }
}
