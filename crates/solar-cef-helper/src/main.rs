#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

fn main() {
    let args = cef::args::Args::new();

    #[cfg(target_os = "macos")]
    let _sandbox = {
        let sandbox_dylib = std::env::current_exe().ok().and_then(|p| {
            p.parent().map(|d| {
                d.join("../../../Chromium Embedded Framework.framework/Libraries/libcef_sandbox.dylib")
            })
        });
        if sandbox_dylib.as_ref().is_some_and(|p| p.exists()) {
            let mut sb = cef::sandbox::Sandbox::new();
            sb.initialize(args.as_main_args());
            Some(sb)
        } else {
            None
        }
    };

    #[cfg(target_os = "macos")]
    let _loader = {
        let exe = std::env::current_exe().expect("Failed to resolve helper executable path");
        let loader = cef::library_loader::LibraryLoader::new(&exe, true);
        assert!(loader.load(), "Failed to load Chromium Embedded Framework");
        loader
    };

    let _ = cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);

    let exit_code = cef::execute_process(Some(args.as_main_args()), None, std::ptr::null_mut());
    std::process::exit(exit_code);
}
