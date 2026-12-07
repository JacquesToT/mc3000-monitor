//! The app icon, drawn in code: a dark rounded square with an orange battery and a
//! lightning bolt (the app's accent colours). Used for the window/Dock and the .app bundle.

use image::{imageops::FilterType, RgbaImage};

const ORANGE: [f32; 3] = [255.0, 140.0, 40.0];
const YELLOW: [f32; 3] = [255.0, 214.0, 80.0];

fn round_box(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - hx + r;
    let qy = (py - cy).abs() - hy + r;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

/// Signed distance to a closed polygon (negative inside).
fn polygon(px: f32, py: f32, v: &[(f32, f32)]) -> f32 {
    let mut d = f32::MAX;
    let mut inside = false;
    let n = v.len();
    for i in 0..n {
        let (ax, ay) = v[i];
        let (bx, by) = v[(i + n - 1) % n];
        let (ex, ey) = (bx - ax, by - ay);
        let (wx, wy) = (px - ax, py - ay);
        let t = ((wx * ex + wy * ey) / (ex * ex + ey * ey)).clamp(0.0, 1.0);
        let (dx, dy) = (wx - ex * t, wy - ey * t);
        d = d.min(dx * dx + dy * dy);
        if (ay > py) != (by > py) && px < (bx - ax) * (py - ay) / (by - ay) + ax {
            inside = !inside;
        }
    }
    let d = d.sqrt();
    if inside {
        -d
    } else {
        d
    }
}

fn cover(d: f32) -> f32 {
    (0.5 - d).clamp(0.0, 1.0)
}

fn mix(a: [f32; 4], c: [f32; 3], alpha: f32) -> [f32; 4] {
    let k = alpha.clamp(0.0, 1.0);
    [
        a[0] + (c[0] - a[0]) * k,
        a[1] + (c[1] - a[1]) * k,
        a[2] + (c[2] - a[2]) * k,
        a[3] + (255.0 - a[3]) * k,
    ]
}

/// The icon at 1024×1024 (macOS layout: content inside an 824 px rounded square).
pub fn render_1024() -> RgbaImage {
    let s = 1024u32;
    let bolt = [(572.0, 330.0), (420.0, 590.0), (512.0, 590.0), (466.0, 800.0), (622.0, 525.0), (530.0, 525.0)];
    RgbaImage::from_fn(s, s, |x, y| {
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let mut c = [0.0f32; 4];
        // Background tile with a soft vertical gradient and a thin light rim.
        let bg = round_box(px, py, 512.0, 512.0, 412.0, 412.0, 185.0);
        let t = ((py - 100.0) / 824.0).clamp(0.0, 1.0);
        let top = [46.0, 50.0, 58.0];
        let bottom = [18.0, 20.0, 24.0];
        let bgc = [
            top[0] + (bottom[0] - top[0]) * t,
            top[1] + (bottom[1] - top[1]) * t,
            top[2] + (bottom[2] - top[2]) * t,
        ];
        c = mix(c, bgc, cover(bg));
        c = mix(c, [80.0, 86.0, 98.0], cover((bg + 3.0).abs() - 3.0) * 0.6);
        // Battery: terminal on top and a thick outline.
        c = mix(c, ORANGE, cover(round_box(px, py, 512.0, 238.0, 78.0, 40.0, 18.0)));
        let body = round_box(px, py, 512.0, 568.0, 196.0, 300.0, 64.0);
        c = mix(c, ORANGE, cover(body.abs() - 19.0));
        // Lightning bolt, yellow at the top fading to orange.
        let k = ((py - 330.0) / 470.0).clamp(0.0, 1.0);
        let bc = [
            YELLOW[0] + (ORANGE[0] - YELLOW[0]) * k,
            YELLOW[1] + (ORANGE[1] - YELLOW[1]) * k,
            YELLOW[2] + (ORANGE[2] - YELLOW[2]) * k,
        ];
        c = mix(c, bc, cover(polygon(px, py, &bolt)));
        image::Rgba([c[0] as u8, c[1] as u8, c[2] as u8, c[3] as u8])
    })
}

pub fn render(size: u32) -> RgbaImage {
    let big = render_1024();
    if size == 1024 {
        big
    } else {
        image::imageops::resize(&big, size, size, FilterType::Lanczos3)
    }
}

/// Window / Dock icon.
pub fn icon_data() -> eframe::egui::IconData {
    let img = render(256);
    eframe::egui::IconData { width: img.width(), height: img.height(), rgba: img.into_raw() }
}

/// Write an .icns for the app bundle with macOS `iconutil`.
#[cfg(target_os = "macos")]
pub fn write_icns(out: &std::path::Path) -> Result<(), String> {
    let set = std::env::temp_dir().join(format!("mc3000-{}.iconset", std::process::id()));
    let _ = std::fs::remove_dir_all(&set);
    std::fs::create_dir_all(&set).map_err(|e| e.to_string())?;
    let big = render_1024();
    for (name, px) in [
        ("icon_16x16", 16),
        ("icon_16x16@2x", 32),
        ("icon_32x32", 32),
        ("icon_32x32@2x", 64),
        ("icon_128x128", 128),
        ("icon_128x128@2x", 256),
        ("icon_256x256", 256),
        ("icon_256x256@2x", 512),
        ("icon_512x512", 512),
        ("icon_512x512@2x", 1024),
    ] {
        let img = if px == 1024 { big.clone() } else { image::imageops::resize(&big, px, px, FilterType::Lanczos3) };
        img.save(set.join(format!("{name}.png"))).map_err(|e| e.to_string())?;
    }
    let st = std::process::Command::new("/usr/bin/iconutil")
        .arg("-c")
        .arg("icns")
        .arg(&set)
        .arg("-o")
        .arg(out)
        .status()
        .map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&set);
    if st.success() {
        Ok(())
    } else {
        Err("iconutil failed".into())
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[test]
    fn icns_is_written() {
        let out = std::env::temp_dir().join("mc3000-icon-test.icns");
        let _ = std::fs::remove_file(&out);
        super::write_icns(&out).unwrap();
        let b = std::fs::read(&out).unwrap();
        assert_eq!(&b[..4], b"icns");
        assert!(b.len() > 50_000);
    }
}
