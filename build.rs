fn main() {
    // Embed Info.plist so macOS knows why the program asks for Bluetooth.
    println!("cargo:rerun-if-changed=Info.plist");
    // Not for the App Store build: it always runs from its bundle, and Apple rejects a second identifier.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") && std::env::var("CARGO_FEATURE_APPSTORE").is_err() {
        let plist = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("Info.plist");
        println!("cargo:rustc-link-arg-bins=-Wl,-sectcreate,__TEXT,__info_plist,{}", plist.display());
    }
}
