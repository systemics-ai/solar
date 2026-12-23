fn main() {
    #[cfg(target_os = "macos")]
    let _loader = {
        let exe = std::env::current_exe().expect("Failed to resolve helper executable path");
        let loader = cef::library_loader::LibraryLoader::new(&exe, true);
        assert!(loader.load(), "Failed to load Chromium Embedded Framework");
        loader
    };

    let _ = cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);

    let args = cef::args::Args::new();
    let exit_code = cef::execute_process(Some(args.as_main_args()), None, std::ptr::null_mut());
    std::process::exit(exit_code);
}
