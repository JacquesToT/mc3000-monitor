//! macOS only lets a program use Bluetooth when the app that "owns" it has a Bluetooth usage
//! text in its Info.plist. A bare binary started by another program is owned by that program,
//! and macOS kills it on the first Bluetooth call. So for Bluetooth we copy ourselves into a
//! small `MC3000 Monitor.app` and reopen from there.

use std::path::PathBuf;

const PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key>
	<string>mc3000-monitor</string>
	<key>CFBundleIdentifier</key>
	<string>local.mc3000-monitor</string>
	<key>CFBundleName</key>
	<string>MC3000 Monitor</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>1.0</string>
	<key>CFBundleIconFile</key>
	<string>AppIcon</string>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSBluetoothAlwaysUsageDescription</key>
	<string>MC3000 Monitor uses Bluetooth to find your SkyRC MC3000 charger, send programs and show live readings.</string>
</dict>
</plist>
"#;

/// True when we already run from inside an .app bundle.
pub fn in_bundle() -> bool {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().contains(".app/Contents/MacOS/"))
        .unwrap_or(false)
}

pub fn bundle_path() -> PathBuf {
    crate::library::data_dir().join("MC3000 Monitor.app")
}

/// Build (or refresh) the bundle from the running program and open it with `args`.
pub fn relaunch_as_app(args: &[&str]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let app = bundle_path();
    let macos = app.join("Contents").join("MacOS");
    std::fs::create_dir_all(&macos).map_err(|e| format!("Creating folder failed: {e}"))?;
    std::fs::write(app.join("Contents").join("Info.plist"), PLIST).map_err(|e| e.to_string())?;
    let res = app.join("Contents").join("Resources");
    if std::fs::create_dir_all(&res).is_ok() {
        // Without an icon the app still works, so a failure here is not fatal.
        let _ = crate::icon::write_icns(&res.join("AppIcon.icns"));
    }
    let target = macos.join("mc3000-monitor");
    // Remove first: overwriting a signed binary in place makes macOS refuse to run it.
    let _ = std::fs::remove_file(&target);
    std::fs::copy(&exe, &target).map_err(|e| format!("Copy failed: {e}"))?;
    let _ = std::process::Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-"])
        .arg(&app)
        .output();
    let st = std::process::Command::new("/usr/bin/open")
        .arg("-n")
        .arg(&app)
        .arg("--args")
        .args(args)
        .status()
        .map_err(|e| format!("Open failed: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err("The app could not be reopened".into())
    }
}
