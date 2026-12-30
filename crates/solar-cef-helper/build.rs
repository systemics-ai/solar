fn main() {
    // On Linux, embed $ORIGIN rpath so solar-helper finds libcef.so beside the binary.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        if std::env::var("PROFILE").as_deref() == Ok("release") {
            println!("cargo::rustc-link-arg=-Wl,-rpath,$ORIGIN");
        } else {
            println!("cargo::rustc-link-arg=-Wl,-rpath,$ORIGIN:$ORIGIN/..");
        }
    }
}
