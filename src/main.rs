mod app;
mod ble;
mod celldb;
mod claude;
mod demo;
mod firmware;
mod flash;
mod github;
mod icon;
mod library;
#[cfg(all(target_os = "macos", not(feature = "appstore")))]
mod macapp;
mod protocol;
mod safety;
mod usb;

use eframe::egui;

/// Name shown in the window title.
#[cfg(not(feature = "appstore"))]
pub const APP_NAME: &str = "MC3000 Monitor";
#[cfg(feature = "appstore")]
pub const APP_NAME: &str = "Charger Monitor for MC3000";
/// Short name for the label in the top bar.
#[cfg(not(feature = "appstore"))]
pub const SHORT_NAME: &str = "MC3000 Monitor";
#[cfg(feature = "appstore")]
pub const SHORT_NAME: &str = "Charger Monitor";

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if let Some(out) = args.iter().position(|a| a == "--ble-scan").and_then(|i| args.get(i + 1)) {
        // Optional read-only probes: --probe 5F:0,5A:0 (command:slot, hex command).
        let probes: Vec<(u8, u8)> = args
            .iter()
            .position(|a| a == "--probe")
            .and_then(|i| args.get(i + 1))
            .map(|p| {
                p.split(',')
                    .filter_map(|x| {
                        let (c, s) = x.split_once(':')?;
                        Some((u8::from_str_radix(c, 16).ok()?, s.parse().ok()?))
                    })
                    .filter(|(c, _)| ble::PROBE_ALLOWED.contains(c))
                    .collect()
            })
            .unwrap_or_default();
        ble::diagnose(std::path::Path::new(out), &probes);
        return Ok(());
    }
    // --icon <file.png>: save the app icon (1024×1024) and quit.
    if let Some(out) = args.iter().position(|a| a == "--icon").and_then(|i| args.get(i + 1)) {
        if let Err(e) = icon::render(1024).save(out) {
            eprintln!("{e}");
        }
        return Ok(());
    }
    // --icns <file.icns>: save the app icon for a bundle (used by scripts/package-macos.sh).
    #[cfg(target_os = "macos")]
    if let Some(out) = args.iter().position(|a| a == "--icns").and_then(|i| args.get(i + 1)) {
        if let Err(e) = icon::write_icns(std::path::Path::new(out)) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    let screenshot = args
        .iter()
        .position(|a| a == "--screenshot")
        .and_then(|i| args.get(i + 1))
        .map(std::path::PathBuf::from);

    // Look for the charger over Bluetooth straight away. macOS only allows Bluetooth from an
    // app bundle, so a bare program reopens itself as one first (not for screenshots).
    #[cfg(all(target_os = "macos", not(feature = "appstore")))]
    if screenshot.is_none()
        && !args.iter().any(|a| a == "--bluetooth")
        && !args.iter().any(|a| a == "--demo")
        && library::auto_bluetooth()
        && !macapp::in_bundle()
    {
        let mut pass = vec!["--bluetooth"];
        if args.iter().any(|a| a == "--programs") {
            pass.push("--programs");
        }
        if args.iter().any(|a| a == "--database") {
            pass.push("--database");
        }
        if args.iter().any(|a| a == "--share") {
            pass.push("--share");
        }
        if macapp::relaunch_as_app(&pass).is_ok() {
            return Ok(());
        }
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(APP_NAME)
        .with_inner_size([1180.0, 760.0])
        .with_min_inner_size([900.0, 600.0])
        .with_icon(std::sync::Arc::new(icon::icon_data()));
    if screenshot.is_some() {
        viewport = viewport.with_active(false);
        #[cfg(target_os = "windows")]
        {
            viewport = viewport.with_window_level(egui::WindowLevel::AlwaysOnBottom);
        }
    }

    #[allow(unused_mut)]
    let mut options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    #[cfg(target_os = "macos")]
    if screenshot.is_some() {
        options.event_loop_builder = Some(Box::new(|b| {
            use winit::platform::macos::EventLoopBuilderExtMacOS;
            b.with_activate_ignoring_other_apps(false);
        }));
    }

    eframe::run_native(
        APP_NAME,
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, screenshot)))),
    )
}
