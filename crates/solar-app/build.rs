fn main() {
    println!("cargo::rerun-if-changed=Resources/solar.rc");
    println!("cargo::rerun-if-changed=Resources/AppIcon.ico");

    // Embed app icon and VERSIONINFO on Windows targets only.
    // Do NOT add an RT_MANIFEST resource — gpui already embeds 1 RT_MANIFEST.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("Resources/solar.rc", embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }

    // On Linux, embed $ORIGIN rpath so solar finds libcef.so placed beside the binary
    // (plus $ORIGIN/.. in non-release profiles so cargo test harnesses in deps/ find libcef.so).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        if std::env::var("PROFILE").as_deref() == Ok("release") {
            println!("cargo::rustc-link-arg=-Wl,-rpath,$ORIGIN");
        } else {
            println!("cargo::rustc-link-arg=-Wl,-rpath,$ORIGIN:$ORIGIN/..");
        }
    }
}
