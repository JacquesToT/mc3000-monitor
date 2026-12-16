//! The open cell database: a public GitHub repo with cells, photos and programs shared by
//! users. This module reads it (index, photos) and keeps a copy in the data folder, so the
//! Database tab also shows the last list without internet. Nothing in it is checked by anyone.

use crate::github::{self, Repo};
use crate::library::data_dir;
use crate::protocol::{Program, MAX_TYPE};
use eframe::egui;
use serde::Deserialize;
use std::io::Read;
use std::path::PathBuf;
use std::sync::mpsc::Sender;

/// Where the files of a database repository are read from.
fn raw_url((o, n): &Repo) -> String {
    format!("https://raw.githubusercontent.com/{o}/{n}/main")
}

/// The database's page on GitHub (the repository's name lives in `github::repo`).
pub fn repo_web() -> String {
    let (o, n) = github::repo();
    format!("https://github.com/{o}/{n}")
}

/// Cell sizes in the order the filter buttons show them.
pub const SIZES: [&str; 13] =
    ["AAAA", "AAA", "AA", "C", "D", "10440", "14500", "16340", "18350", "18650", "21700", "26650", "other"];
const MAX_INDEX: u64 = 20 * 1024 * 1024;
const MAX_PHOTO: u64 = 2 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct DbProgram {
    pub file: String,
    pub by: String,
    pub name: String,
    #[serde(default)]
    pub note: String,
    pub program: Program,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct DbCell {
    pub slug: String,
    pub brand: String,
    pub model: String,
    pub size: String,
    pub batt_type: u8,
    pub capacity_mah: u32,
    #[serde(default)]
    pub note: String,
    pub submitted_by: String,
    #[serde(default)]
    pub photos: Vec<String>,
    #[serde(default)]
    pub programs: Vec<DbProgram>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Index {
    pub cells: Vec<DbCell>,
    /// Entries that could not be read and were left out.
    pub skipped: usize,
}

#[derive(Deserialize)]
struct RawIndex {
    #[serde(default)]
    version: u32,
    cells: Vec<serde_json::Value>,
}

/// `[a-z0-9]+(-[a-z0-9]+)*`, at most 64 characters. Slugs end up in paths and URLs, so
/// anything else from the network is refused.
pub fn safe_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.split('-').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
}

/// `photos/<1..5>.jpg` or `.png`.
pub fn safe_photo(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("photos/") else { return false };
    let Some((n, ext)) = rest.split_once('.') else { return false };
    matches!(n, "1" | "2" | "3" | "4" | "5") && matches!(ext, "jpg" | "png")
}

/// Read `index.json`. A cell that cannot be read is skipped, not fatal; programs are brought
/// inside the charger's limits so what is shown is what would be added.
pub fn parse_index(bytes: &[u8]) -> Result<Index, String> {
    let raw: RawIndex = serde_json::from_slice(bytes).map_err(|e| format!("The community database index is not readable: {e}"))?;
    if raw.version > 1 {
        return Err("This community database needs a newer version of MC3000 Monitor".into());
    }
    let mut idx = Index::default();
    for v in raw.cells {
        match serde_json::from_value::<DbCell>(v) {
            Ok(mut c) if safe_slug(&c.slug) => {
                c.photos.retain(|p| safe_photo(p));
                c.batt_type = c.batt_type.min(MAX_TYPE);
                for p in &mut c.programs {
                    p.program.clamp();
                }
                idx.cells.push(c);
            }
            _ => idx.skipped += 1,
        }
    }
    Ok(idx)
}

fn base_from(v: Option<String>) -> String {
    match v {
        Some(s) if !s.trim().is_empty() => s.trim().trim_end_matches('/').to_string(),
        _ => raw_url(&github::repo()),
    }
}

/// The database address; `MC3000_CELLS_URL` replaces it for testing (`file://` works too).
pub fn base_url() -> String {
    base_from(std::env::var("MC3000_CELLS_URL").ok())
}

fn cache_dir() -> PathBuf {
    // A test address or test repository keeps its own copy, apart from the real database's.
    let set = |k: &str| std::env::var(k).map_or(false, |s| !s.trim().is_empty());
    let custom = set("MC3000_CELLS_URL") || set("MC3000_CELLS_REPO");
    data_dir().join(if custom { "celldb-custom" } else { "celldb" })
}

fn get(url: &str, max: u64) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    if let Some(path) = url.strip_prefix("file://") {
        std::fs::File::open(path).and_then(|f| f.take(max + 1).read_to_end(&mut buf)).map_err(|e| format!("{path}: {e}"))?;
    } else {
        ureq::get(url)
            .set("User-Agent", "MC3000-Monitor")
            .timeout(std::time::Duration::from_secs(20))
            .call()
            .map_err(|e| match e {
                ureq::Error::Status(code, _) => format!("The community database answered with error {code} ({url})"),
                e => format!("Could not reach the community database: {e}"),
            })?
            .into_reader()
            .take(max + 1)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())?;
    }
    if buf.len() as u64 > max {
        return Err("The community database sent more than expected".into());
    }
    Ok(buf)
}

/// The list from the last time it was fetched, if any.
pub fn load_cached() -> Option<Index> {
    parse_index(&std::fs::read(cache_dir().join("index.json")).ok()?).ok()
}

pub enum Msg {
    Index(Result<Index, String>),
    /// `key` is `<slug>/<photo path>`.
    Photo { key: String, image: Result<egui::ColorImage, String> },
}

/// Fetch `index.json` in a thread and report back through `tx`.
pub fn spawn_index(tx: Sender<Msg>, ctx: egui::Context) {
    std::thread::spawn(move || {
        let r = get(&format!("{}/index.json", base_url()), MAX_INDEX).and_then(|b| {
            let idx = parse_index(&b)?;
            let _ = std::fs::create_dir_all(cache_dir());
            let _ = std::fs::write(cache_dir().join("index.json"), &b);
            Ok(idx)
        });
        let _ = tx.send(Msg::Index(r));
        ctx.request_repaint();
    });
}

/// Fetch one photo (from the saved copy when there is one) in a thread, as a picture ready for a texture.
pub fn spawn_photo(tx: Sender<Msg>, ctx: egui::Context, slug: String, photo: String) {
    std::thread::spawn(move || {
        let key = format!("{slug}/{photo}");
        let r = photo_image(&slug, &photo);
        let _ = tx.send(Msg::Photo { key, image: r });
        ctx.request_repaint();
    });
}

/// The saved copy of a photo of a cell, when it has been fetched (the Community tab fetches
/// every photo of the cell it shows).
pub fn cached_photo(slug: &str, photo: &str) -> Option<PathBuf> {
    if !safe_slug(slug) || !safe_photo(photo) {
        return None;
    }
    let file = cache_dir().join("photos").join(slug).join(photo.trim_start_matches("photos/"));
    file.is_file().then_some(file)
}

fn photo_image(slug: &str, photo: &str) -> Result<egui::ColorImage, String> {
    if !safe_slug(slug) || !safe_photo(photo) {
        return Err("Unusable photo name".into());
    }
    let file = cache_dir().join("photos").join(slug).join(photo.trim_start_matches("photos/"));
    let bytes = match std::fs::read(&file) {
        Ok(b) => b,
        Err(_) => {
            let b = get(&format!("{}/cells/{slug}/{photo}", base_url()), MAX_PHOTO)?;
            if let Some(dir) = file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&file, &b);
            b
        }
    };
    decode(&bytes)
}

/// Decode a JPEG or PNG, at most 1200 px on the long side.
fn decode(bytes: &[u8]) -> Result<egui::ColorImage, String> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().map_err(|e| e.to_string())?;
    let mut lim = image::Limits::default();
    lim.max_image_width = Some(8000);
    lim.max_image_height = Some(8000);
    reader.limits(lim);
    let img = reader.decode().map_err(|e| format!("Photo not readable: {e}"))?;
    let img = if img.width().max(img.height()) > 1200 { img.thumbnail(1200, 1200) } else { img };
    let rgba = img.to_rgba8();
    Ok(egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROG: &str = r#"{"batt_type":6,"capacity":2000,"mode":0,"charge_current":1000,"discharge_current":500,"discharge_end_v":900,"charge_end_v":1650,"charge_end_current":100,"discharge_end_current":250,"cycle_count":1,"rest_min":10,"cycle_mode":0,"peak_sense_mv":5,"trickle_ma":0,"restart_v":1350,"cut_temp_c":45,"cut_time_min":600}"#;

    fn cell(slug: &str) -> String {
        format!(
            r#"{{"slug":"{slug}","brand":"Panasonic","model":"eneloop","size":"AA","batt_type":6,"capacity_mah":2000,"note":"","submitted_by":"someone",
            "photos":["photos/1.jpg","../evil.jpg","photos/9.jpg"],
            "programs":[{{"file":"someone--charge.json","by":"someone","name":"Charge","note":"","program":{PROG}}}]}}"#
        )
    }

    #[test]
    fn index_is_read() {
        let idx = parse_index(format!(r#"{{"version":1,"cells":[{}]}}"#, cell("panasonic-eneloop")).as_bytes()).unwrap();
        assert_eq!(idx.skipped, 0);
        let c = &idx.cells[0];
        assert_eq!((c.brand.as_str(), c.size.as_str(), c.capacity_mah), ("Panasonic", "AA", 2000));
        assert_eq!(c.photos, vec!["photos/1.jpg"]); // unsafe names are dropped
        assert_eq!(c.programs[0].program.charge_current, 1000);
    }

    #[test]
    fn bad_cells_are_skipped_not_fatal() {
        let json = format!(
            r#"{{"version":1,"cells":[{},{{"slug":"broken"}},{}]}}"#,
            cell("a-1"),
            cell("../etc")
        );
        let idx = parse_index(json.as_bytes()).unwrap();
        assert_eq!(idx.cells.len(), 1);
        assert_eq!(idx.skipped, 2);
    }

    #[test]
    fn empty_and_wrong_indexes() {
        assert!(parse_index(br#"{"version":1,"cells":[]}"#).unwrap().cells.is_empty());
        assert!(parse_index(b"nope").is_err());
        assert!(parse_index(br#"{"version":2,"cells":[]}"#).is_err());
    }

    #[test]
    fn programs_are_clamped_on_read() {
        let hot = PROG.replace("\"charge_current\":1000", "\"charge_current\":9000");
        let json = cell("x").replace(PROG, &hot);
        let idx = parse_index(format!(r#"{{"cells":[{json}]}}"#).as_bytes()).unwrap();
        assert_eq!(idx.cells[0].programs[0].program.charge_current, 3000);
    }

    #[test]
    fn slugs_and_photo_names() {
        assert!(safe_slug("panasonic-eneloop-bk-3mcde"));
        for bad in ["", "-a", "a-", "a--b", "A", "a/b", "..", "a b", &"a".repeat(65)] {
            assert!(!safe_slug(bad), "{bad}");
        }
        assert!(safe_photo("photos/3.png"));
        for bad in ["photos/0.jpg", "photos/6.jpg", "photos/1.gif", "x/1.jpg", "photos/../1.jpg", "photos/1.jpg/x"] {
            assert!(!safe_photo(bad), "{bad}");
        }
    }

    #[test]
    fn base_url_override() {
        let default = raw_url(&github::repo());
        assert_eq!(base_from(None), default);
        assert_eq!(base_from(Some("  ".into())), default);
        assert_eq!(raw_url(&("me".into(), "test-cells".into())), "https://raw.githubusercontent.com/me/test-cells/main");
        assert_eq!(base_from(Some("file:///tmp/db/".into())), "file:///tmp/db");
    }

    #[test]
    fn file_urls_are_read_and_limited() {
        let dir = std::env::temp_dir().join(format!("mc3000-celldb-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("index.json");
        std::fs::write(&f, br#"{"version":1,"cells":[]}"#).unwrap();
        let url = format!("file://{}", f.display());
        assert!(parse_index(&get(&url, 1000).unwrap()).unwrap().cells.is_empty());
        assert!(get(&url, 5).is_err());
        assert!(get("file:///nonexistent/index.json", 1000).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
