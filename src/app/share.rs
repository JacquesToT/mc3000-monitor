//! Share a library program with the open cell database, and edit or delete your own
//! submissions there. Every change is one pull request: the database's check merges it, or
//! closes it with its reasons, which this window shows.

use super::{card, program_rows, warning_lines, App, ACCENT, C_TEMP, WARN};
use crate::celldb::{DbCell, SIZES};
use crate::github::{self, Change, Content, Fail, PrState};
use crate::library::{Library, Saved};
use crate::protocol::{Program, TYPE_NAMES};
use crate::safety::{self, SafetySettings};
use eframe::egui::{self, Color32, RichText, Vec2};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_PHOTOS: usize = 5;
/// The same limit as the database's check (`tools/validate.py`).
const MAX_PHOTO_BYTES: usize = 600 * 1024;
const MAX_PHOTO_PX: u32 = 1600;
/// How long a pull request is followed before the window says it is still waiting.
const FOLLOW: Duration = Duration::from_secs(180);
pub(super) const PHOTO_EXT: [&str; 5] = ["jpg", "jpeg", "png", "heic", "heif"];

const PERMISSION: &str = "GitHub will ask you to let MC3000 Monitor write to the public repositories of your account. \
The app only uses this for its own copy (fork) of the community database, mc3000-cells, to send what you share as a pull request. \
The sign-in is kept in the macOS Keychain; Sign out removes it.";

// ---------- names, files and checks (no UI, no network) ----------

/// `[a-z0-9]+(-[a-z0-9]+)*` from free text, at most `max` characters.
pub(super) fn slugify(s: &str, max: usize) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in s.chars().map(|c| c.to_ascii_lowercase()) {
        if c.is_ascii_alphanumeric() {
            if gap && !out.is_empty() {
                out.push('-');
            }
            gap = false;
            out.push(c);
        } else {
            gap = true;
        }
    }
    out.truncate(max);
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// The folder name of a new cell, from brand and model.
fn cell_slug(brand: &str, model: &str) -> String {
    slugify(&format!("{} {}", brand.trim(), model.trim()), 64)
}

/// A program's file name in `programs/`.
fn program_file(login: &str, name: &str) -> String {
    format!("{login}--{}.json", slugify(name, 40))
}

/// Characters the database's check refuses in texts: control and invisible ones.
fn bad_char(c: char) -> bool {
    c.is_control()
        || matches!(c as u32,
            0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x180E | 0x200B..=0x200F | 0x2028..=0x202E
            | 0x2060..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB | 0xE000..=0xF8FF | 0xE0000..=0xE007F | 0xF0000..=0x10FFFF)
}

/// What is wrong with a text, the way the check sees it: `lo..=hi` characters, not blank, nothing invisible.
fn text_problem(what: &str, s: &str, lo: usize, hi: usize) -> Option<String> {
    let n = s.chars().count();
    if lo > 0 && s.trim().is_empty() {
        Some(format!("{what} is empty"))
    } else if n < lo || n > hi {
        Some(format!("{what} must be {lo} to {hi} characters"))
    } else if s.chars().any(bad_char) {
        Some(format!("{what} contains control or invisible characters"))
    } else {
        None
    }
}

#[derive(Serialize)]
struct CellJson<'a> {
    brand: &'a str,
    model: &'a str,
    size: &'a str,
    batt_type: u8,
    capacity_mah: u32,
    note: &'a str,
    submitted_by: &'a str,
}

#[derive(Serialize)]
struct ProgramJson<'a> {
    name: &'a str,
    note: &'a str,
    program: &'a Program,
}

fn to_json(v: &impl Serialize) -> Vec<u8> {
    let mut b = serde_json::to_vec_pretty(v).unwrap_or_default();
    b.push(b'\n');
    b
}

// ---------- a first guess at the cell, from a library program ----------

/// Brands as they are written. The first word(s) of a program's name are looked up here.
const BRANDS: [&str; 31] = [
    "Panasonic", "Sanyo", "Samsung", "LG", "Sony", "Murata", "Molicel", "Fujitsu", "GP", "IKEA", "Duracell", "Varta",
    "Energizer", "Ansmann", "Nitecore", "Keeppower", "Vapcell", "Xtar", "EVE", "Tenergy", "EBL", "Amazon Basics",
    "Powerex", "Fenix", "Olight", "Liitokala", "Efest", "Sofirn", "Lishen", "Kodak", "Philips",
];
/// Words for the program rather than the cell; dropped at the ends of the model (and
/// "capacity test").
const MODE_WORDS: [&str; 13] = [
    "charge", "charging", "discharge", "discharging", "storage", "store", "cycle", "cycles", "cycling", "refresh",
    "break-in", "breakin", "test",
];
/// Chemistries and filler words that are no part of a model.
const NOT_MODEL: [&str; 20] = [
    "liion", "li-ion", "lion", "lipo", "life", "lifepo4", "lfp", "lihv", "nimh", "ni-mh", "nicd", "ni-cd", "nizn",
    "ni-zn", "lto", "na-ion", "cell", "cells", "size", "battery",
];

/// What the share window fills in for a library program. All of it stays editable.
#[derive(Debug, Default, PartialEq)]
struct Guess {
    brand: String,
    model: String,
    size: String,
    /// The program's name in the database.
    name: String,
}

/// Text outside brackets (with a space where a bracket group was), and the text of each group.
fn split_groups(s: &str) -> (String, Vec<String>) {
    let (mut top, mut groups, mut cur, mut depth) = (String::new(), Vec::new(), String::new(), 0);
    for c in s.chars() {
        match c {
            '(' | '[' => {
                if depth == 0 {
                    cur.clear();
                    top.push(' ');
                } else {
                    cur.push(c);
                }
                depth += 1;
            }
            ')' | ']' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    groups.push(std::mem::take(&mut cur));
                } else {
                    cur.push(c);
                }
            }
            _ if depth > 0 => cur.push(c),
            _ => top.push(c),
        }
    }
    if depth > 0 {
        groups.push(cur);
    }
    (top, groups)
}

/// Every cell size `text` names: a size as a word of its own ("AA", "(AAA)", "18650"), inside
/// a model code ("INR18650-25R"), and C or D only as "(C)" or next to "size" / "cell".
fn sizes_named(text: &str) -> Vec<&'static str> {
    let (top, groups) = split_groups(text);
    let mut out: Vec<&'static str> = Vec::new();
    for (i, seg) in std::iter::once(&top).chain(&groups).enumerate() {
        let toks: Vec<String> = seg.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).map(|t| t.to_uppercase()).collect();
        for (k, t) in toks.iter().enumerate() {
            let near = |w: &[&str]| [k.wrapping_sub(1), k + 1].iter().any(|&j| toks.get(j).map_or(false, |n| w.contains(&n.as_str())));
            let mut hits: Vec<&str> = Vec::new();
            match t.as_str() {
                "AAAA" | "AAA" | "AA" => hits.push(t),
                "C" | "D" if (i > 0 && toks.len() == 1) || near(&["SIZE", "CELL", "CELLS", "BATTERY"]) => hits.push(t),
                _ => hits.extend(t.split(|c: char| !c.is_ascii_digit()).filter(|r| r.len() == 5)),
            }
            for h in hits {
                if let Some(size) = SIZES.iter().find(|s| **s == h && **s != "other") {
                    if !out.contains(size) {
                        out.push(size);
                    }
                }
            }
        }
    }
    out
}

/// A word without the punctuation around it, in lower case.
fn bare(w: &str) -> String {
    w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()
}

/// A setting rather than a name: "1A", "0.5C", "950mA", "4.20V", "2000mAh", "0.95".
fn is_value(w: &str) -> bool {
    let w = bare(w);
    if !w.starts_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    let cut = w.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',')).unwrap_or(w.len());
    let (num, unit) = w.split_at(cut);
    match unit {
        "" => num.contains(['.', ',']),
        _ => ["a", "ma", "mah", "v", "mv", "c", "w", "h", "min"].contains(&unit),
    }
}

/// Drops words for the program (mode words, values, lone punctuation) from both ends.
fn trim_mode_words(words: &mut Vec<&str>) {
    let noise = |w: &str| {
        let b = bare(w);
        b.is_empty() || is_value(w) || MODE_WORDS.contains(&b.as_str()) || ["a", "ma", "mah", "v", "mv"].contains(&b.as_str())
    };
    let test = |a: &str, b: &str| bare(a) == "capacity" && bare(b) == "test";
    loop {
        let n = words.len();
        if n >= 2 && test(words[n - 2], words[n - 1]) {
            words.truncate(n - 2);
        } else if words.last().map_or(false, |w| noise(w)) {
            words.pop();
        } else {
            break;
        }
    }
    loop {
        if words.len() >= 2 && test(words[0], words[1]) {
            words.drain(..2);
        } else if words.first().map_or(false, |w| noise(w)) {
            words.remove(0);
        } else {
            break;
        }
    }
}

/// The program's settings as a short name, for when the library name describes the cell.
fn mode_label(p: &Program) -> String {
    let amps = |ma: u16| format!("{:.2}", ma as f32 / 1000.0).trim_end_matches('0').trim_end_matches('.').to_string();
    match p.mode {
        crate::protocol::MODE_CHARGE => format!("Charge {} A", amps(p.charge_current)),
        crate::protocol::MODE_DISCHARGE => format!("Discharge {} A", amps(p.discharge_current)),
        crate::protocol::MODE_STORAGE if crate::protocol::is_li(p.batt_type) => format!("Storage {:.2} V", p.charge_end_v as f32 / 1000.0),
        crate::protocol::MODE_CYCLE => format!("Cycle {}× {}", p.cycle_count, crate::protocol::CYCLE_MODES[p.cycle_mode.min(3) as usize]),
        _ => p.mode_name().to_string(),
    }
}

/// A first guess at the cell (brand, model, size) and the program's name, from the name and
/// note of a library program. Left empty where it is not clear.
fn guess_cell(name: &str, note: &str, p: &Program) -> Guess {
    let one = |v: Vec<&str>| if v.len() == 1 { v[0].to_string() } else { String::new() };
    let in_name = sizes_named(name);
    let (top, _) = split_groups(name);
    let mut words: Vec<&str> = top.split_whitespace().collect();
    trim_mode_words(&mut words);
    let mut brand = String::new();
    for b in BRANDS {
        let bw: Vec<&str> = b.split(' ').collect();
        if words.len() >= bw.len() && words.iter().zip(&bw).all(|(w, b)| bare(w) == b.to_lowercase()) {
            words.drain(..bw.len());
        } else if words.first().map_or(false, |w| bare(w) == b.replace(' ', "").to_lowercase()) {
            words.remove(0);
        } else {
            continue;
        }
        brand = b.to_string();
        break;
    }
    if brand.is_empty() && words.first().map_or(false, |w| bare(w) == "eneloop") {
        brand = "Panasonic".into();
    }
    if brand.is_empty() && in_name.is_empty() {
        // The name is not about the cell: keep it as the program's name.
        return Guess { size: one(sizes_named(note)), name: name.trim().to_string(), ..Default::default() };
    }
    let size = if in_name.is_empty() { one(sizes_named(note)) } else { one(in_name) };
    let drop = |b: &str| {
        let sized = SIZES.iter().any(|s| *s != "other" && s.to_lowercase() == b) && (b.len() > 1 || b == size.to_lowercase());
        sized || NOT_MODEL.contains(&b)
    };
    // Also "C-cell", "AA-size".
    words.retain(|w| {
        let b = bare(w);
        !(drop(&b) || (b.contains('-') && b.split('-').all(drop)))
    });
    trim_mode_words(&mut words);
    let model: Vec<&str> = words.iter().map(|w| if bare(w) == "eneloop" { "eneloop" } else { w }).collect();
    let model = model.join(" ").trim_matches(|c: char| c.is_whitespace() || ",;:-–—/".contains(c)).to_string();
    Guess { brand, model, size, name: mode_label(p) }
}

/// The database cell that a guessed new cell already is: the same battery type, and the
/// same brand and model or the same folder name.
fn known_cell<'a>(f: &Form, cells: &'a [DbCell]) -> Option<&'a DbCell> {
    let (b, m) = (f.brand.trim().to_lowercase(), f.model.trim().to_lowercase());
    if b.is_empty() || m.is_empty() {
        return None;
    }
    let slug = cell_slug(&b, &m);
    cells.iter().find(|c| c.batt_type == f.batt_type && ((c.brand.to_lowercase() == b && c.model.to_lowercase() == m) || c.slug == slug))
}

/// A photo of the cell after the change.
#[derive(Clone, Debug, PartialEq)]
enum PhotoSrc {
    /// Already in the database, by its path in the cell folder (`photos/2.jpg`).
    Keep(String),
    /// A new photo (JPEG).
    New(Vec<u8>),
}

/// What one submission does to a cell's folder.
#[derive(Default, Debug)]
struct Plan {
    /// The cell must not be in the database yet.
    new_cell: bool,
    /// New contents of `cell.json`.
    cell: Option<Vec<u8>>,
    /// Every photo after the change, in order; `None` leaves the photos alone.
    photos: Option<Vec<PhotoSrc>>,
    /// Program file to write in `programs/`: file name and contents.
    program: Option<(String, Vec<u8>)>,
    /// Program file to take out of `programs/`.
    remove: Option<String>,
    /// Take out the whole cell.
    delete_cell: bool,
}

/// The files of the commit for `plan`, from what the cell's folder holds on `main` now
/// (`have`: path inside the folder and blob SHA).
fn build_changes(slug: &str, have: &[(String, String)], plan: &Plan) -> Result<Vec<Change>, String> {
    let dir = format!("cells/{slug}/");
    let sha_of = |rel: &str| have.iter().find(|(p, _)| p == rel).map(|(_, s)| s.clone());
    if plan.new_cell && !have.is_empty() {
        return Err("A cell with this name is already in the community database. Refresh the list and choose it as an existing cell.".into());
    }
    if !plan.new_cell && have.is_empty() {
        return Err("This cell is no longer in the community database. Refresh the list.".into());
    }
    let mut out = Vec::new();
    let remove = |out: &mut Vec<Change>, rel: &str| out.push(Change { path: format!("{dir}{rel}"), content: None });
    if plan.delete_cell {
        for (rel, _) in have {
            remove(&mut out, rel);
        }
        return Ok(out);
    }
    // A file that is already there with the same blob is left out.
    let put = |out: &mut Vec<Change>, rel: &str, c: Content| {
        if let Content::Blob(s) = &c {
            if sha_of(rel).as_deref() == Some(s.as_str()) {
                return;
            }
        }
        out.push(Change { path: format!("{dir}{rel}"), content: Some(c) });
    };
    if let Some(c) = &plan.cell {
        put(&mut out, "cell.json", Content::Bytes(c.clone()));
    }
    if let Some(photos) = &plan.photos {
        let mut names = Vec::new();
        for (i, p) in photos.iter().enumerate() {
            let (name, c) = match p {
                PhotoSrc::Keep(rel) => {
                    let sha = sha_of(rel).ok_or("A photo is no longer in the community database. Refresh the list and try again.")?;
                    let ext = if rel.ends_with(".png") { "png" } else { "jpg" };
                    (format!("photos/{}.{ext}", i + 1), Content::Blob(sha))
                }
                PhotoSrc::New(b) => (format!("photos/{}.jpg", i + 1), Content::Bytes(b.clone())),
            };
            put(&mut out, &name, c);
            names.push(name);
        }
        for (rel, _) in have {
            if rel.starts_with("photos/") && !names.contains(rel) {
                remove(&mut out, rel);
            }
        }
    }
    if let Some(old) = &plan.remove {
        if sha_of(&format!("programs/{old}")).is_none() {
            return Err("This program is no longer in the community database. Refresh the list.".into());
        }
        if plan.program.as_ref().map(|(f, _)| f) != Some(old) {
            remove(&mut out, &format!("programs/{old}"));
        }
    }
    if let Some((file, bytes)) = &plan.program {
        let rel = format!("programs/{file}");
        if sha_of(&rel).is_some() && plan.remove.as_ref() != Some(file) {
            return Err("You already shared a program with this name for this cell. Choose another name.".into());
        }
        put(&mut out, &rel, Content::Bytes(bytes.clone()));
    }
    Ok(out)
}

static TMP_ID: AtomicU64 = AtomicU64::new(0);

/// Read a photo (HEIC through macOS `sips`) and make it ready for the database.
pub(super) fn prepare_photo(path: &Path) -> Result<Vec<u8>, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let bytes = if ext == "heic" || ext == "heif" {
        let out = std::env::temp_dir().join(format!("mc3000-share-{}-{}.jpg", std::process::id(), TMP_ID.fetch_add(1, Ordering::Relaxed)));
        let st = std::process::Command::new("/usr/bin/sips")
            .args(["-s", "format", "jpeg"])
            .arg(path)
            .arg("--out")
            .arg(&out)
            .output()
            .map_err(|e| format!("HEIC conversion failed: {e}"))?;
        let b = if st.status.success() { std::fs::read(&out).map_err(|e| e.to_string()) } else { Err("HEIC conversion failed".to_string()) };
        let _ = std::fs::remove_file(&out);
        b?
    } else {
        std::fs::read(path).map_err(|e| format!("Photo could not be read: {e}"))?
    };
    shrink_photo(&bytes)
}

/// Turned upright, at most 1600 px, saved again as JPEG (so EXIF and the location in it are
/// gone), and below the database's limit (lower quality first, then smaller).
fn shrink_photo(bytes: &[u8]) -> Result<Vec<u8>, String> {
    use image::ImageDecoder;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().map_err(|e| e.to_string())?;
    let mut lim = image::Limits::default();
    lim.max_image_width = Some(20000);
    lim.max_image_height = Some(20000);
    reader.limits(lim);
    let mut dec = reader.into_decoder().map_err(|e| format!("Photo could not be read: {e}"))?;
    let orientation = dec.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(dec).map_err(|e| format!("Photo could not be read: {e}"))?;
    img.apply_orientation(orientation);
    let mut side = MAX_PHOTO_PX;
    loop {
        let rgb = if img.width().max(img.height()) > side {
            img.resize(side, side, image::imageops::FilterType::Triangle).to_rgb8()
        } else {
            img.to_rgb8()
        };
        for q in [85u8, 75, 65, 55, 45] {
            let mut out = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q).encode_image(&rgb).map_err(|e| e.to_string())?;
            if out.len() <= MAX_PHOTO_BYTES {
                return Ok(out);
            }
        }
        side = side * 3 / 4;
        if side < 320 {
            return Err("The photo could not be made small enough".into());
        }
    }
}

/// A chosen photo made ready for upload, with a thumbnail for the window.
fn photo_ready(path: &Path) -> Result<(Vec<u8>, egui::ColorImage), String> {
    let jpeg = prepare_photo(path)?;
    let thumb = thumbnail(&jpeg)?;
    Ok((jpeg, thumb))
}

/// The photos of library program `s` that are still there, at most `MAX_PHOTOS`.
fn library_photos(s: &Saved, dir: &Path) -> Vec<PathBuf> {
    let ok = |n: &&String| crate::library::photo_name_ok(n) && dir.join(n).is_file();
    s.photos.iter().filter(ok).map(|n| dir.join(n)).take(MAX_PHOTOS).collect()
}

/// A photo of a library program: made ready when it was added, so normally used as it is.
fn library_photo(path: &Path) -> Result<(Vec<u8>, egui::ColorImage), String> {
    let b = std::fs::read(path).map_err(|e| format!("Photo could not be read: {e}"))?;
    let jpeg = if b.len() <= MAX_PHOTO_BYTES && b.starts_with(&[0xff, 0xd8, 0xff]) { b } else { shrink_photo(&b)? };
    let thumb = thumbnail(&jpeg)?;
    Ok((jpeg, thumb))
}

pub(super) fn thumbnail(jpeg: &[u8]) -> Result<egui::ColorImage, String> {
    let img = image::load_from_memory(jpeg).map_err(|e| e.to_string())?.thumbnail(240, 240).to_rgba8();
    Ok(egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw()))
}

// ---------- window state ----------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    SignIn,
    Share,
    EditCell,
    EditProgram,
    DeleteProgram,
    DeleteCell,
}

enum NewPhoto {
    Busy,
    Ready { jpeg: Vec<u8>, tex: egui::TextureHandle },
    Failed(String),
}

enum PhotoItem {
    /// In the database already (`photos/1.jpg`).
    Keep(String),
    New { id: u64, name: String, state: NewPhoto },
}

#[derive(Debug)]
enum Outcome {
    Failed(Fail),
    NothingToSend,
    Merged,
    Rejected(Vec<String>),
    /// Still open after `FOLLOW`.
    Waiting,
}

#[derive(Default)]
struct Run {
    /// Job number, to match messages from its thread.
    job: u64,
    busy: bool,
    step: String,
    pr: Option<github::Pr>,
    outcome: Option<Outcome>,
}

struct Form {
    kind: Kind,
    /// The cell in the database: chosen (Share) or being edited or deleted.
    slug: Option<String>,
    new_cell: bool,
    search: String,
    brand: String,
    model: String,
    size: String,
    capacity: u32,
    cell_note: String,
    batt_type: u8,
    photos: Vec<PhotoItem>,
    program: Program,
    name: String,
    note: String,
    /// Program file being edited or deleted.
    file: Option<String>,
    /// Edit program: library program whose settings replace the current ones.
    lib_pick: Option<usize>,
    agree: bool,
    /// What the edit started from, to see whether anything changed.
    orig: String,
    /// Shared from the library: choose the matching database cell once the list is loaded.
    pick: bool,
    run: Run,
}

impl Form {
    fn new(kind: Kind) -> Form {
        Form {
            kind,
            slug: None,
            new_cell: true,
            search: String::new(),
            brand: String::new(),
            model: String::new(),
            size: String::new(),
            capacity: 0,
            cell_note: String::new(),
            batt_type: 0,
            photos: Vec::new(),
            program: Program::default(),
            name: String::new(),
            note: String::new(),
            file: None,
            lib_pick: None,
            agree: false,
            orig: String::new(),
            pick: false,
            run: Run::default(),
        }
    }

    fn from_cell(kind: Kind, c: &DbCell) -> Form {
        let mut f = Form::new(kind);
        f.slug = Some(c.slug.clone());
        f.new_cell = false;
        f.brand = c.brand.clone();
        f.model = c.model.clone();
        f.size = c.size.clone();
        f.capacity = c.capacity_mah;
        f.cell_note = c.note.clone();
        f.batt_type = c.batt_type;
        f.photos = c.photos.iter().map(|p| PhotoItem::Keep(p.clone())).collect();
        f
    }

    /// The cell's details and photos are part of what is sent.
    fn with_cell_fields(&self) -> bool {
        (self.kind == Kind::Share && self.new_cell) || self.kind == Kind::EditCell
    }

    fn with_program(&self) -> bool {
        matches!(self.kind, Kind::Share | Kind::EditProgram)
    }

    /// Everything an edit can change, as one text.
    fn fingerprint(&self) -> String {
        let photos: Vec<String> = self
            .photos
            .iter()
            .map(|p| match p {
                PhotoItem::Keep(s) => s.clone(),
                PhotoItem::New { id, .. } => format!("new {id}"),
            })
            .collect();
        format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            self.brand,
            self.model,
            self.size,
            self.capacity,
            self.cell_note,
            photos.join(","),
            self.name,
            self.note,
            serde_json::to_string(&self.program).unwrap_or_default()
        )
    }

    fn ready_photos(&self) -> usize {
        self.photos.iter().filter(|p| matches!(p, PhotoItem::Keep(_) | PhotoItem::New { state: NewPhoto::Ready { .. }, .. })).count()
    }
}

/// What still stands in the way of sending, in the words the window shows.
fn problems(f: &Form, login: Option<&str>, cells: &[DbCell]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if f.kind == Kind::SignIn {
        return out;
    }
    if login.is_none() {
        out.push("Sign in to GitHub first".into());
    }
    let cell = f.slug.as_ref().and_then(|s| cells.iter().find(|c| &c.slug == s));
    let own = |by: &str| login.map_or(false, |l| by.eq_ignore_ascii_case(l));
    match f.kind {
        Kind::Share if !f.new_cell => match cell {
            None => out.push("Choose the cell in the list".into()),
            Some(c) if c.batt_type != f.program.batt_type => out.push("That cell has another battery type than the program".into()),
            _ => {}
        },
        Kind::Share => {
            let slug = cell_slug(&f.brand, &f.model);
            if slug.is_empty() && !(f.brand.trim().is_empty() || f.model.trim().is_empty()) {
                out.push("Brand and model need some letters or digits (a–z, 0–9)".into());
            } else if !slug.is_empty() && cells.iter().any(|c| c.slug == slug) {
                out.push("This cell is already in the community database: choose ‘Cell in the community database’ above".into());
            }
        }
        _ => {
            if cell.is_none() {
                out.push("This cell is not in the community database list any more. Refresh the Community database tab.".into());
            }
        }
    }
    if matches!(f.kind, Kind::EditCell | Kind::DeleteCell) && !cell.map_or(false, |c| own(&c.submitted_by)) {
        out.push("Only the person who shared this cell can change or delete it".into());
    }
    if f.with_cell_fields() {
        out.extend(text_problem("Brand", f.brand.trim(), 1, 60));
        out.extend(text_problem("Model", f.model.trim(), 1, 60));
        if !SIZES.contains(&f.size.as_str()) {
            out.push("Choose the size".into());
        }
        if !(1..=50000).contains(&f.capacity) {
            out.push("Enter the capacity (1 to 50000 mAh)".into());
        }
        out.extend(text_problem("The cell's note", f.cell_note.trim(), 0, 300));
        let busy = f.photos.iter().filter(|p| matches!(p, PhotoItem::New { state: NewPhoto::Busy, .. })).count();
        let failed = f.photos.iter().filter(|p| matches!(p, PhotoItem::New { state: NewPhoto::Failed(_), .. })).count();
        if busy > 0 {
            out.push("Photos are still being prepared".into());
        } else if failed > 0 {
            out.push("Remove the photos that could not be read".into());
        } else if f.ready_photos() == 0 {
            out.push("Add at least one photo of the cell with its label readable".into());
        } else if f.ready_photos() > MAX_PHOTOS {
            out.push(format!("At most {MAX_PHOTOS} photos"));
        }
    }
    if f.with_program() {
        let name = f.name.trim();
        if let Some(p) = text_problem("The program name", name, 1, 60) {
            out.push(p);
        } else if slugify(name, 40).is_empty() {
            out.push("The program name needs some letters or digits (a–z, 0–9)".into());
        } else if let (Some(c), Some(l)) = (cell, login) {
            let file = program_file(l, name);
            if f.file.as_ref() != Some(&file) && c.programs.iter().any(|p| p.file == file) {
                out.push("You already shared a program with this name for this cell".into());
            }
        }
        out.extend(text_problem("The program's note", f.note.trim(), 0, 300));
        let mut clamped = f.program.clone();
        clamped.clamp();
        if clamped != f.program {
            out.push("Some settings are outside the charger's limits. Fix them in the program editor first.".into());
        }
        if f.program.batt_type != f.batt_type {
            out.push(format!("The battery type must be {}, like the cell's", TYPE_NAMES[f.batt_type.min(9) as usize]));
        }
    }
    if matches!(f.kind, Kind::EditProgram | Kind::DeleteProgram) {
        let mine = match (&f.file, login) {
            (Some(file), Some(l)) => file.starts_with(&format!("{l}--")),
            _ => false,
        };
        if !mine {
            out.push("Only the person who shared this program can change or delete it".into());
        }
        if f.kind == Kind::DeleteProgram && cell.map_or(false, |c| c.programs.len() <= 1) {
            out.push("A cell needs at least one program; only the person who shared the cell can delete it as a whole".into());
        }
    }
    if f.kind == Kind::DeleteCell {
        if let Some(c) = cell {
            if c.programs.iter().any(|p| !own(&p.by)) {
                out.push("Programs of others are in this cell, so it cannot be deleted".into());
            }
        }
    }
    if matches!(f.kind, Kind::EditCell | Kind::EditProgram) && f.fingerprint() == f.orig {
        out.push("Nothing has been changed yet".into());
    }
    if matches!(f.kind, Kind::Share | Kind::EditCell | Kind::EditProgram) && !f.agree {
        out.push("Tick the confirmation box".into());
    }
    out
}

/// Puts `paths` in the window's photo list (at most `MAX_PHOTOS` in all) and returns the ones
/// to read, with their id.
fn photo_jobs(f: &mut Form, paths: Vec<PathBuf>, next_id: &mut u64) -> Vec<(u64, PathBuf)> {
    let mut jobs = Vec::new();
    for path in paths {
        if f.photos.len() >= MAX_PHOTOS {
            break;
        }
        let (item, job) = photo_item(path, next_id);
        f.photos.push(item);
        jobs.extend(job);
    }
    jobs
}

/// Puts `path` in the place of photo `k` (the cell's own photo, one from the library or a new
/// one) and returns the job to read it.
fn replace_photo(f: &mut Form, k: usize, path: PathBuf, next_id: &mut u64) -> Option<(u64, PathBuf)> {
    if k >= f.photos.len() {
        return None;
    }
    let (item, job) = photo_item(path, next_id);
    f.photos[k] = item;
    job
}

/// A chosen photo for the list, still to be read (with a new id, so a late result for what
/// it replaces is ignored).
fn photo_item(path: PathBuf, next_id: &mut u64) -> (PhotoItem, Option<(u64, PathBuf)>) {
    let id = *next_id;
    *next_id += 1;
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if !PHOTO_EXT.contains(&ext.as_str()) {
        return (PhotoItem::New { id, name, state: NewPhoto::Failed("not a JPEG, PNG or HEIC photo".into()) }, None);
    }
    (PhotoItem::New { id, name, state: NewPhoto::Busy }, Some((id, path)))
}

// ---------- the worker thread ----------

enum Msg {
    /// Who the stored sign-in belongs to (None: there is none).
    User(Option<Result<String, Fail>>),
    /// Device flow: the code to enter on GitHub.
    Code { code: String, uri: String },
    SignedIn(Result<String, Fail>),
    /// A photo made ready for upload, with a thumbnail.
    Photo { id: u64, r: Result<(Vec<u8>, egui::ColorImage), String> },
    Step { job: u64, text: String },
    Opened { job: u64, pr: github::Pr },
    Done { job: u64, outcome: Outcome },
}

struct Job {
    id: u64,
    slug: String,
    plan: Plan,
    title: String,
    body: String,
}

/// The job for the window's contents; `cell` is the chosen cell from the index. Whether it
/// may be sent is decided by `problems`, not here.
fn make_job(f: &Form, login: &str, cell: Option<&DbCell>, id: u64) -> Result<Job, String> {
    let (brand, model, cell_note, name, note) = (f.brand.trim(), f.model.trim(), f.cell_note.trim(), f.name.trim(), f.note.trim());
    let label = cell.map_or_else(|| format!("{brand} {model}"), |c| format!("{} {}", c.brand, c.model));
    let mut plan = Plan::default();
    let program_json = || (program_file(login, name), to_json(&ProgramJson { name, note, program: &f.program }));
    let cell_json = |by: &str| to_json(&CellJson { brand, model, size: &f.size, batt_type: f.batt_type, capacity_mah: f.capacity, note: cell_note, submitted_by: by });
    let photos = || -> Vec<PhotoSrc> {
        f.photos
            .iter()
            .filter_map(|p| match p {
                PhotoItem::Keep(s) => Some(PhotoSrc::Keep(s.clone())),
                PhotoItem::New { state: NewPhoto::Ready { jpeg, .. }, .. } => Some(PhotoSrc::New(jpeg.clone())),
                _ => None,
            })
            .collect()
    };
    let (slug, title) = match f.kind {
        Kind::SignIn => return Err("Nothing to send".into()),
        Kind::Share if f.new_cell => {
            plan.new_cell = true;
            plan.cell = Some(cell_json(login));
            plan.photos = Some(photos());
            plan.program = Some(program_json());
            (cell_slug(brand, model), format!("Add cell {label}"))
        }
        Kind::Share => {
            plan.program = Some(program_json());
            (f.slug.clone().unwrap_or_default(), format!("Add program ‘{name}’ to {label}"))
        }
        Kind::EditCell => {
            let by = cell.map_or(login, |c| c.submitted_by.as_str());
            plan.cell = Some(cell_json(by));
            plan.photos = Some(photos());
            (f.slug.clone().unwrap_or_default(), format!("Update cell {label}"))
        }
        Kind::EditProgram => {
            plan.program = Some(program_json());
            plan.remove = f.file.clone();
            (f.slug.clone().unwrap_or_default(), format!("Update program ‘{name}’ of {label}"))
        }
        Kind::DeleteProgram => {
            plan.remove = f.file.clone();
            (f.slug.clone().unwrap_or_default(), format!("Delete program ‘{name}’ from {label}"))
        }
        Kind::DeleteCell => {
            plan.delete_cell = true;
            (f.slug.clone().unwrap_or_default(), format!("Delete cell {label}"))
        }
    };
    if !crate::celldb::safe_slug(&slug) {
        return Err("This cell's name cannot be used as a folder name".into());
    }
    let body = if matches!(f.kind, Kind::DeleteCell | Kind::DeleteProgram) {
        "Sent with MC3000 Monitor.".to_string()
    } else {
        "Sent with MC3000 Monitor.\n\nThe submitter confirmed: the photos are their own, this is released under CC0 1.0, and it is right to the best of their knowledge.".to_string()
    };
    Ok(Job { id, slug, plan, title: title.chars().take(120).collect(), body })
}

/// Send `job` as one commit and a pull request. `None`: the database already has exactly this.
fn submit(job: &Job, step: &dyn Fn(&str)) -> Result<Option<(github::Gh, github::Pr)>, Fail> {
    let upstream = github::repo();
    step("Checking your GitHub sign-in…");
    let gh = github::Gh::connect()?;
    step("Reading the cell in the community database…");
    let (base, tree) = gh.head(&upstream)?;
    let have = gh.files_in(&upstream, &tree, &format!("cells/{}", job.slug))?;
    let changes = build_changes(&job.slug, &have, &job.plan)?;
    if changes.is_empty() {
        return Ok(None);
    }
    let head = gh.push_repo(&upstream, step)?;
    let Some(commit) = gh.commit(&head, &base, &tree, &changes, &job.title, step)? else {
        return Ok(None);
    };
    step("Making a branch…");
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let branch = format!("mc3000/{}-{secs}", job.slug);
    gh.branch(&head, &branch, &commit)?;
    step("Opening a pull request…");
    let label = if head == upstream { branch } else { format!("{}:{branch}", head.0) };
    let pr = gh.open_pr(&upstream, &label, &job.title, &job.body)?;
    Ok(Some((gh, pr)))
}

/// Follow a pull request until the database's check merges or closes it (at most `FOLLOW`).
fn follow(gh: &github::Gh, pr: &github::Pr, step: &dyn Fn(&str)) -> Outcome {
    let upstream = github::repo();
    let start = Instant::now();
    let mut errors = 0;
    loop {
        std::thread::sleep(Duration::from_secs(5));
        match gh.pr_state(&upstream, pr.number) {
            Ok(PrState::Merged) => return Outcome::Merged,
            Ok(PrState::Closed) => {
                // The check comments with its reasons before it closes the pull request.
                let lines = gh.bot_comments(&upstream, pr.number).map(|c| github::rejected_lines(&c)).unwrap_or_default();
                return Outcome::Rejected(lines);
            }
            Ok(PrState::Open) => errors = 0,
            Err(f) if f.auth => return Outcome::Failed(f),
            Err(_) => errors += 1,
        }
        if errors >= 4 || start.elapsed() > FOLLOW {
            return Outcome::Waiting;
        }
        let s = start.elapsed().as_secs();
        step(&format!("Waiting for the community database's check… {}:{:02}", s / 60, s % 60));
    }
}

/// The window's thread: send `job`, then follow the check, reporting through `tx`.
fn run_job(job: Job, tx: Sender<Msg>, ctx: egui::Context) {
    let send = |m: Msg| {
        let _ = tx.send(m);
        ctx.request_repaint();
    };
    let step = |s: &str| send(Msg::Step { job: job.id, text: s.to_string() });
    let outcome = match submit(&job, &step) {
        Ok(Some((gh, pr))) => {
            send(Msg::Opened { job: job.id, pr: pr.clone() });
            follow(&gh, &pr, &step)
        }
        Ok(None) => Outcome::NothingToSend,
        Err(f) => Outcome::Failed(f),
    };
    send(Msg::Done { job: job.id, outcome });
}

/// What a button in the window asked for; done after drawing.
enum Act {
    SignIn,
    CancelSignIn,
    SignOut,
    ChoosePhotos,
    /// Choose another photo for place `k`.
    ReplacePhoto(usize),
    Send,
    OpenUrl(String),
}

pub(super) struct ShareState {
    /// The signed-in GitHub account (lower case), once known.
    pub(super) login: Option<String>,
    /// The stored sign-in has been looked at.
    checked: bool,
    checking: bool,
    auth_error: Option<String>,
    /// Device flow in progress: code and address.
    device: Option<(String, String)>,
    signing_in: bool,
    cancel: Arc<AtomicBool>,
    form: Option<Form>,
    /// `--share`: open the window for the selected program once.
    auto: bool,
    next_id: u64,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Default for ShareState {
    fn default() -> Self {
        let (tx, rx) = channel();
        ShareState {
            login: None,
            checked: false,
            checking: false,
            auth_error: None,
            device: None,
            signing_in: false,
            cancel: Arc::new(AtomicBool::new(false)),
            form: None,
            auto: std::env::args().any(|a| a == "--share"),
            next_id: 1,
            tx,
            rx,
        }
    }
}

// ---------- drawing ----------

fn account_ui(ui: &mut egui::Ui, st: &ShareState, act: &mut Vec<Act>) {
    if let Some(l) = &st.login {
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("Signed in to GitHub as {l}")).color(Color32::GRAY));
            if !github::token_from_env() && ui.small_button("Sign out").clicked() {
                act.push(Act::SignOut);
            }
        });
        return;
    }
    card(ui, |ui| {
        ui.label(RichText::new("Sign in with GitHub").strong());
        ui.add(egui::Label::new(RichText::new(PERMISSION).small().color(Color32::LIGHT_GRAY)).wrap());
        ui.add_space(4.0);
        if st.checking {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Checking your sign-in…");
            });
        } else if let Some((code, uri)) = &st.device {
            ui.label("Enter this code on the GitHub page that opened in your browser:");
            ui.horizontal(|ui| {
                ui.label(RichText::new(code).monospace().size(22.0).strong().color(ACCENT));
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(code.clone());
                }
                if ui.button("Open GitHub").clicked() {
                    act.push(Act::OpenUrl(uri.clone()));
                }
            });
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Waiting for you to approve on GitHub…");
                if ui.small_button("Cancel").clicked() {
                    act.push(Act::CancelSignIn);
                }
            });
        } else if st.signing_in {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Contacting GitHub…");
            });
        } else if !github::sign_in_available() {
            ui.colored_label(C_TEMP, "Signing in to GitHub is not set up in this build of MC3000 Monitor.");
        } else if ui.button("Sign in with GitHub").clicked() {
            act.push(Act::SignIn);
        }
        if let Some(e) = &st.auth_error {
            ui.add(egui::Label::new(RichText::new(e).color(C_TEMP)).wrap());
        }
    });
}

fn heading(ui: &mut egui::Ui, t: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(t).size(15.0).strong());
}

fn type_name(t: u8) -> &'static str {
    TYPE_NAMES[t.min(9) as usize]
}

/// Brand, model, size, capacity and note of a new or edited cell.
fn cell_fields_ui(ui: &mut egui::Ui, f: &mut Form) {
    egui::Grid::new("share_cell").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
        ui.label("Brand");
        ui.add(egui::TextEdit::singleline(&mut f.brand).char_limit(60).hint_text("e.g. Panasonic").desired_width(300.0));
        ui.end_row();
        ui.label("Model");
        ui.add(egui::TextEdit::singleline(&mut f.model).char_limit(60).hint_text("e.g. eneloop BK-3MCDE").desired_width(300.0));
        ui.end_row();
        ui.label("Size");
        egui::ComboBox::from_id_salt("share_size").selected_text(if f.size.is_empty() { "Choose…" } else { f.size.as_str() }).show_ui(ui, |ui| {
            for s in SIZES {
                ui.selectable_value(&mut f.size, s.to_string(), s);
            }
        });
        ui.end_row();
        ui.label("Capacity");
        ui.add(egui::DragValue::new(&mut f.capacity).range(0..=50000).speed(10).suffix(" mAh"));
        ui.end_row();
        ui.label("Battery type");
        ui.label(RichText::new(type_name(f.batt_type)).monospace()).on_hover_text("Comes from the program and cannot be changed here");
        ui.end_row();
        ui.label("Note");
        ui.add(egui::TextEdit::singleline(&mut f.cell_note).char_limit(300).hint_text("optional").desired_width(300.0));
        ui.end_row();
    });
}

/// New cell, or one already in the database (same battery type as the program).
fn cell_choice_ui(ui: &mut egui::Ui, f: &mut Form, cells: &[DbCell], loading: bool) {
    heading(ui, "Cell");
    ui.horizontal(|ui| {
        ui.radio_value(&mut f.new_cell, true, "New cell");
        ui.radio_value(&mut f.new_cell, false, "Cell in the community database");
    });
    if f.new_cell {
        cell_fields_ui(ui, f);
        let slug = cell_slug(&f.brand, &f.model);
        if !slug.is_empty() {
            ui.label(RichText::new(format!("Folder in the community database: cells/{slug}")).small().color(Color32::GRAY));
        }
        return;
    }
    ui.add(egui::TextEdit::singleline(&mut f.search).hint_text("Search – e.g. eneloop, 18650").desired_width(f32::INFINITY));
    let words: Vec<String> = f.search.split_whitespace().map(|w| w.to_lowercase()).collect();
    let fits: Vec<&DbCell> = cells
        .iter()
        .filter(|c| c.batt_type == f.batt_type)
        .filter(|c| {
            let hay = format!("{} {} {} {}", c.brand, c.model, c.size, c.submitted_by).to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .collect();
    egui::Frame::default().fill(Color32::from_rgb(16, 17, 20)).corner_radius(6.0).inner_margin(4.0).show(ui, |ui| {
        egui::ScrollArea::vertical().id_salt("share_cells").max_height(140.0).auto_shrink([false, true]).show(ui, |ui| {
            for c in &fits {
                let on = f.slug.as_deref() == Some(c.slug.as_str());
                let text = format!("{} {} · {} · {} mAh · {} program{}", c.brand, c.model, c.size, c.capacity_mah, c.programs.len(), if c.programs.len() == 1 { "" } else { "s" });
                if ui.selectable_label(on, text).clicked() {
                    f.slug = Some(c.slug.clone());
                }
            }
            if fits.is_empty() {
                let t = if loading {
                    "Loading the community database…".to_string()
                } else if cells.iter().any(|c| c.batt_type == f.batt_type) {
                    "No cell matches the search".to_string()
                } else {
                    format!("No {} cells in the community database yet", type_name(f.batt_type))
                };
                ui.label(RichText::new(t).color(Color32::GRAY));
            }
        });
    });
    ui.label(RichText::new(format!("Only {} cells are listed: the program's battery type.", type_name(f.batt_type))).small().color(Color32::GRAY));
}

/// Thumbnails with a remove button, and a button to add more.
fn photos_ui(ui: &mut egui::Ui, f: &mut Form, slug: Option<&str>, keep_tex: &dyn Fn(&str) -> Option<egui::TextureHandle>, act: &mut Vec<Act>) {
    heading(ui, "Photos");
    ui.add(
        egui::Label::new(
            RichText::new("1 to 5 photos of the cell itself, with the label readable. They are made smaller and saved without location data.")
                .small()
                .color(Color32::GRAY),
        )
        .wrap(),
    );
    let mut remove_at: Option<usize> = None;
    let mut replace_at: Option<usize> = None;
    ui.horizontal_wrapped(|ui| {
        for (k, p) in f.photos.iter().enumerate() {
            ui.vertical(|ui| {
                let tex = match p {
                    PhotoItem::Keep(path) => slug.and_then(|s| keep_tex(&format!("{s}/{path}"))),
                    PhotoItem::New { state: NewPhoto::Ready { tex, .. }, .. } => Some(tex.clone()),
                    _ => None,
                };
                match (tex, p) {
                    (Some(t), _) => {
                        let s = t.size_vec2();
                        ui.image(egui::load::SizedTexture::new(t.id(), Vec2::new(s.x * 90.0 / s.y.max(1.0), 90.0)));
                    }
                    (None, PhotoItem::New { state: NewPhoto::Busy, .. }) => {
                        ui.add_sized(Vec2::new(90.0, 90.0), egui::Spinner::new());
                    }
                    (None, PhotoItem::New { name, state: NewPhoto::Failed(e), .. }) => {
                        ui.set_max_width(160.0);
                        ui.add(egui::Label::new(RichText::new(format!("{name}: {e}")).small().color(C_TEMP)).wrap());
                    }
                    (None, PhotoItem::Keep(path)) => {
                        ui.add_sized(Vec2::new(90.0, 90.0), egui::Label::new(RichText::new(path.as_str()).small().color(Color32::GRAY)));
                    }
                    (None, _) => {}
                }
                ui.horizontal(|ui| {
                    if ui.small_button("Replace…").on_hover_text("Choose another photo for this place").clicked() {
                        replace_at = Some(k);
                    }
                    if ui.small_button("Remove").clicked() {
                        remove_at = Some(k);
                    }
                });
            });
        }
    });
    if let Some(k) = remove_at {
        f.photos.remove(k);
    }
    if let Some(k) = replace_at {
        act.push(Act::ReplacePhoto(k));
    }
    ui.horizontal(|ui| {
        if ui.add_enabled(f.photos.len() < MAX_PHOTOS, egui::Button::new("Add photos…")).clicked() {
            act.push(Act::ChoosePhotos);
        }
        ui.label(RichText::new("or drop them on this window").small().color(Color32::GRAY));
    });
}

/// Name, note and settings of the program.
fn program_ui(ui: &mut egui::Ui, f: &mut Form, lib: &Library, safety_settings: &SafetySettings) {
    heading(ui, "Program");
    egui::Grid::new("share_prog").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
        ui.label("Name");
        ui.add(egui::TextEdit::singleline(&mut f.name).char_limit(60).hint_text("e.g. Charge 0.5C").desired_width(300.0));
        ui.end_row();
        ui.label("Note");
        ui.add(egui::TextEdit::singleline(&mut f.note).char_limit(300).hint_text("optional – e.g. what it is for").desired_width(300.0));
        ui.end_row();
        if f.kind == Kind::EditProgram {
            ui.label("Settings");
            let current = f.lib_pick.and_then(|i| lib.programs.get(i)).map_or("Keep the current settings".to_string(), |s| format!("From ‘{}’", s.name));
            let bt = f.batt_type;
            egui::ComboBox::from_id_salt("share_lib").selected_text(current).width(300.0).show_ui(ui, |ui| {
                for (i, s) in lib.programs.iter().enumerate().filter(|(_, s)| s.program.batt_type == bt) {
                    if ui.selectable_label(f.lib_pick == Some(i), &s.name).on_hover_text(s.program.summary()).clicked() {
                        f.lib_pick = Some(i);
                        f.program = s.program.clone();
                    }
                }
            });
            ui.end_row();
        }
    });
    egui::Grid::new("share_rows").num_columns(2).spacing([16.0, 3.0]).show(ui, |ui| {
        for (label, value) in program_rows(&f.program) {
            ui.label(RichText::new(label).color(Color32::LIGHT_GRAY));
            ui.label(RichText::new(value).monospace());
            ui.end_row();
        }
    });
    warning_lines(ui, &safety::check_program(&f.program, None, safety_settings));
}

fn outcome_ui(ui: &mut egui::Ui, o: &Outcome, kind: Kind) {
    let green = Color32::from_rgb(110, 220, 120);
    let wrap = |ui: &mut egui::Ui, t: &str, c: Color32| {
        ui.add(egui::Label::new(RichText::new(t).color(c)).wrap());
    };
    match o {
        Outcome::Merged => {
            let what = if matches!(kind, Kind::DeleteCell | Kind::DeleteProgram) { "It has been removed from the community database." } else { "It is in the community database now." };
            wrap(ui, &format!("✔ Done. {what} The list in the Community database tab can take a few minutes to show it."), green);
        }
        Outcome::Rejected(lines) => {
            wrap(ui, "The community database's check did not accept this:", C_TEMP);
            if lines.is_empty() {
                wrap(ui, "(no reason given – see the pull request on GitHub)", Color32::GRAY);
            }
            for l in lines {
                wrap(ui, &format!("• {l}"), C_TEMP);
            }
            wrap(ui, "Fix it and send again.", Color32::GRAY);
        }
        Outcome::Waiting => wrap(
            ui,
            "The check has not finished yet. Follow the pull request on GitHub and refresh the Community database tab later.",
            WARN,
        ),
        Outcome::NothingToSend => wrap(ui, "Nothing to send: the community database already has exactly this.", WARN),
        Outcome::Failed(e) => wrap(ui, &e.text, C_TEMP),
    }
}

impl App {
    /// Find out once who the stored sign-in belongs to (in a thread).
    pub(super) fn share_check(&mut self, ctx: &egui::Context) {
        if self.share.checked {
            return;
        }
        self.share.checked = true;
        self.share.checking = true;
        let (tx, ctx) = (self.share.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = github::has_token().then(|| github::Gh::connect().map(|g| g.login));
            let _ = tx.send(Msg::User(r));
            ctx.request_repaint();
        });
    }

    fn share_sign_in(&mut self, ctx: &egui::Context) {
        if self.share.signing_in {
            return;
        }
        self.share.signing_in = true;
        self.share.device = None;
        self.share.auth_error = None;
        self.share.cancel = Arc::new(AtomicBool::new(false));
        let (tx, ctx, cancel) = (self.share.tx.clone(), ctx.clone(), self.share.cancel.clone());
        std::thread::spawn(move || {
            let r = github::device_start().and_then(|d| {
                let _ = tx.send(Msg::Code { code: d.user_code.clone(), uri: d.uri.clone() });
                ctx.request_repaint();
                crate::firmware::open_url(&d.uri);
                github::device_wait(&d, &cancel)
            });
            let _ = tx.send(Msg::SignedIn(r));
            ctx.request_repaint();
        });
    }

    pub(super) fn share_sign_out(&mut self) {
        github::sign_out();
        self.share.login = None;
        self.share.auth_error = None;
    }

    fn share_show(&mut self, ctx: &egui::Context, f: Form) {
        if !self.db.opened {
            self.db_refresh(ctx);
        }
        self.share_check(ctx);
        self.share.form = Some(f);
    }

    /// The sign-in on its own (from the Database tab).
    pub(super) fn share_sign_in_window(&mut self, ctx: &egui::Context) {
        self.share_show(ctx, Form::new(Kind::SignIn));
    }

    /// "Share to community database…" for library program `i`.
    pub(super) fn share_open(&mut self, ctx: &egui::Context, i: usize) {
        let Some(s) = self.lib.programs.get(i) else { return };
        let mut f = Form::new(Kind::Share);
        f.program = s.program.clone();
        f.batt_type = s.program.batt_type;
        f.capacity = s.program.capacity as u32;
        let g = guess_cell(&s.name, &s.note, &s.program);
        let clean = |t: &str, n: usize| -> String { t.chars().filter(|c| !bad_char(*c)).take(n).collect() };
        f.brand = clean(&g.brand, 60);
        f.model = clean(&g.model, 60);
        f.size = g.size;
        f.name = clean(&g.name, 60);
        f.note = s.note.chars().map(|c| if c.is_control() { ' ' } else { c }).filter(|c| !bad_char(*c)).take(300).collect();
        f.pick = true;
        // The program's own photos start the list for a new cell (copies: removing one here
        // leaves the library alone).
        let photos = library_photos(s, &crate::library::photo_dir());
        self.share_show(ctx, f);
        self.share_photos(ctx, photos, library_photo);
    }

    pub(super) fn share_edit_cell(&mut self, ctx: &egui::Context, c: &DbCell) {
        let mut f = Form::from_cell(Kind::EditCell, c);
        f.orig = f.fingerprint();
        self.share_show(ctx, f);
    }

    pub(super) fn share_edit_program(&mut self, ctx: &egui::Context, c: &DbCell, k: usize) {
        let Some(p) = c.programs.get(k) else { return };
        let mut f = Form::from_cell(Kind::EditProgram, c);
        f.program = p.program.clone();
        f.name = p.name.clone();
        f.note = p.note.clone();
        f.file = Some(p.file.clone());
        f.orig = f.fingerprint();
        self.share_show(ctx, f);
    }

    /// Delete program `k` of a cell, or the whole cell (`None`). Deleting the only program of
    /// your own cell deletes the cell, since a cell needs at least one program.
    pub(super) fn share_delete(&mut self, ctx: &egui::Context, c: &DbCell, k: Option<usize>) {
        let own_cell = self.share.login.as_deref().map_or(false, |l| c.submitted_by.eq_ignore_ascii_case(l));
        let whole = k.is_none() || (own_cell && c.programs.len() <= 1);
        let mut f = Form::from_cell(if whole { Kind::DeleteCell } else { Kind::DeleteProgram }, c);
        if let Some(p) = k.and_then(|k| c.programs.get(k)) {
            f.name = p.name.clone();
            f.file = Some(p.file.clone());
        }
        self.share_show(ctx, f);
    }

    /// Whether dropped photos go to the share window.
    pub(super) fn share_wants_photos(&self) -> bool {
        self.share.form.as_ref().map_or(false, |f| f.with_cell_fields() && !f.run.busy)
    }

    pub(super) fn share_add_photos(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        self.share_photos(ctx, paths, photo_ready);
    }

    /// Adds `paths` to the window's photos; `make` reads each in a thread.
    fn share_photos(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>, make: fn(&Path) -> Result<(Vec<u8>, egui::ColorImage), String>) {
        let Some(f) = self.share.form.as_mut() else { return };
        let jobs = photo_jobs(f, paths, &mut self.share.next_id);
        self.share_read(ctx, jobs, make);
    }

    /// Reads the photos of `jobs` in threads; the window gets them by id.
    fn share_read(&self, ctx: &egui::Context, jobs: Vec<(u64, PathBuf)>, make: fn(&Path) -> Result<(Vec<u8>, egui::ColorImage), String>) {
        for (id, path) in jobs {
            let (tx, ctx) = (self.share.tx.clone(), ctx.clone());
            std::thread::spawn(move || {
                let r = make(&path);
                let _ = tx.send(Msg::Photo { id, r });
                ctx.request_repaint();
            });
        }
    }

    pub(super) fn share_poll(&mut self, ctx: &egui::Context) {
        if self.share.auto {
            self.share.auto = false;
            if let Some(i) = self.selected {
                self.share_open(ctx, i);
            }
        }
        while let Ok(m) = self.share.rx.try_recv() {
            match m {
                Msg::User(r) => {
                    self.share.checking = false;
                    match r {
                        None => {}
                        Some(Ok(l)) => {
                            self.share.login = Some(l);
                            self.share.auth_error = None;
                            if self.share.form.as_ref().map_or(false, |f| f.kind == Kind::SignIn) {
                                self.share.form = None;
                            }
                        }
                        Some(Err(f)) => {
                            if f.auth {
                                github::sign_out();
                            } else {
                                // No connection, say: look again next time.
                                self.share.checked = false;
                            }
                            self.share.auth_error = Some(f.text);
                        }
                    }
                }
                Msg::Code { code, uri } => self.share.device = Some((code, uri)),
                Msg::SignedIn(r) => {
                    self.share.signing_in = false;
                    self.share.device = None;
                    match r {
                        Ok(l) => {
                            self.share.auth_error = None;
                            if self.share.form.as_ref().map_or(false, |f| f.kind == Kind::SignIn) {
                                self.share.form = None;
                            }
                            self.say(ctx, format!("Signed in to GitHub as {l}"));
                            self.share.login = Some(l);
                        }
                        Err(f) => self.share.auth_error = Some(f.text),
                    }
                }
                Msg::Photo { id, r } => {
                    let Some(f) = self.share.form.as_mut() else { continue };
                    for p in &mut f.photos {
                        if let PhotoItem::New { id: pid, state, .. } = p {
                            if *pid == id {
                                *state = match r {
                                    Ok((jpeg, img)) => NewPhoto::Ready { jpeg, tex: ctx.load_texture(format!("share-photo-{id}"), img, egui::TextureOptions::LINEAR) },
                                    Err(e) => NewPhoto::Failed(e),
                                };
                                break;
                            }
                        }
                    }
                }
                Msg::Step { job, text } => {
                    if let Some(f) = self.share.form.as_mut().filter(|f| f.run.job == job) {
                        f.run.step = text;
                    }
                }
                Msg::Opened { job, pr } => {
                    if let Some(f) = self.share.form.as_mut().filter(|f| f.run.job == job) {
                        f.run.pr = Some(pr);
                    }
                }
                Msg::Done { job, outcome } => {
                    if let Outcome::Failed(Fail { auth: true, .. }) = &outcome {
                        github::sign_out();
                        self.share.login = None;
                    }
                    if matches!(outcome, Outcome::Merged) {
                        self.db_refresh(ctx);
                    }
                    match self.share.form.as_mut().filter(|f| f.run.job == job) {
                        Some(f) => {
                            f.run.busy = false;
                            f.run.outcome = Some(outcome);
                        }
                        None => {
                            // The window was closed meanwhile: say how it ended.
                            let t = match outcome {
                                Outcome::Merged => "Your change is in the community database".to_string(),
                                Outcome::Rejected(_) => "The community database's check did not accept your change – see the pull request on GitHub".to_string(),
                                Outcome::Waiting => "The community database's check has not finished yet – see the pull request on GitHub".to_string(),
                                Outcome::NothingToSend => "Nothing was sent: the community database already had exactly this".to_string(),
                                Outcome::Failed(e) => format!("Sending to the community database failed: {}", e.text),
                            };
                            self.say(ctx, t);
                        }
                    }
                }
            }
        }
    }

    /// Build the job for the window's contents and send it in a thread.
    fn share_send(&mut self, ctx: &egui::Context) {
        let Some(login) = self.share.login.clone() else { return };
        let Some(f) = self.share.form.as_ref() else { return };
        let cell = f.slug.as_ref().and_then(|s| self.db.cells().iter().find(|c| &c.slug == s));
        let id = self.share.next_id;
        let job = make_job(f, &login, cell, id);
        self.share.next_id += 1;
        let Some(f) = self.share.form.as_mut() else { return };
        match job {
            Err(e) => f.run.outcome = Some(Outcome::Failed(e.into())),
            Ok(job) => {
                f.run = Run { job: id, busy: true, step: "Starting…".into(), ..Default::default() };
                let (tx, ctx) = (self.share.tx.clone(), ctx.clone());
                std::thread::spawn(move || run_job(job, tx, ctx));
            }
        }
    }

    /// The share / edit / delete window; drawn from `update`, so it works on every tab.
    pub(super) fn share_window(&mut self, ctx: &egui::Context) {
        let Some(mut f) = self.share.form.take() else { return };
        if f.pick && !self.db.is_loading() {
            f.pick = false;
            if let Some(c) = known_cell(&f, self.db.cells()).filter(|_| f.new_cell) {
                f.new_cell = false;
                f.slug = Some(c.slug.clone());
                f.search = format!("{} {}", c.brand, c.model);
            }
        }
        let probs = problems(&f, self.share.login.as_deref(), self.db.cells());
        let title = match f.kind {
            Kind::SignIn => "Sign in to GitHub",
            Kind::Share => "Share to the community database",
            Kind::EditCell => "Edit cell in the community database",
            Kind::EditProgram => "Edit program in the community database",
            Kind::DeleteProgram => "Delete program from the community database",
            Kind::DeleteCell => "Delete cell from the community database",
        };
        let mut open = true;
        let mut close = false;
        let mut act: Vec<Act> = Vec::new();
        // The form scrolls; the status and the buttons below it stay in view.
        let max_h = (ctx.screen_rect().height() - 360.0).max(200.0);
        let locked = f.run.busy || matches!(f.run.outcome, Some(Outcome::Merged | Outcome::Waiting));
        let db = &self.db;
        let keep_tex = |key: &str| db.photo_texture(key).cloned();
        egui::Window::new(title)
            .id(egui::Id::new("share_window"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_width(540.0);
                egui::ScrollArea::vertical().id_salt("share_scroll").max_height(max_h).show(ui, |ui| {
                    account_ui(ui, &self.share, &mut act);
                    ui.add_enabled_ui(!locked, |ui| match f.kind {
                        Kind::SignIn => {}
                        Kind::Share => {
                            ui.label(RichText::new(format!("Shares a copy of the library program as a pull request to the community database ({}/{}). Everyone can see and use it.", github::repo().0, github::repo().1)).small().color(Color32::GRAY));
                            cell_choice_ui(ui, &mut f, db.cells(), db.is_loading());
                            if f.new_cell {
                                let slug = cell_slug(&f.brand, &f.model);
                                photos_ui(ui, &mut f, Some(&slug), &keep_tex, &mut act);
                            }
                            program_ui(ui, &mut f, &self.lib, &self.app_settings.safety);
                        }
                        Kind::EditCell => {
                            heading(ui, "Cell");
                            cell_fields_ui(ui, &mut f);
                            let slug = f.slug.clone();
                            photos_ui(ui, &mut f, slug.as_deref(), &keep_tex, &mut act);
                        }
                        Kind::EditProgram => {
                            ui.label(RichText::new(format!("Cell: {} {} · {}", f.brand, f.model, f.size)).color(Color32::LIGHT_GRAY));
                            program_ui(ui, &mut f, &self.lib, &self.app_settings.safety);
                        }
                        Kind::DeleteProgram | Kind::DeleteCell => {
                            let t = if f.kind == Kind::DeleteCell {
                                format!("The cell {} {} is taken out of the community database, with its photos and programs.", f.brand, f.model)
                            } else {
                                format!("The program ‘{}’ is taken out of the cell {} {}.", f.name, f.brand, f.model)
                            };
                            ui.label(RichText::new(t).strong());
                            ui.add(
                                egui::Label::new(
                                    RichText::new("This is done with a pull request, like sharing. People who already added it to their library keep their copy.")
                                        .small()
                                        .color(Color32::GRAY),
                                )
                                .wrap(),
                            );
                        }
                    });
                });
                if f.kind == Kind::SignIn {
                    return;
                }
                ui.separator();
                if matches!(f.kind, Kind::Share | Kind::EditCell | Kind::EditProgram) {
                    let t = if f.with_cell_fields() {
                        "The photos are my own. I release this under CC0 1.0 (public domain), and it is right to the best of my knowledge."
                    } else {
                        "I release this under CC0 1.0 (public domain), and it is right to the best of my knowledge."
                    };
                    ui.add_enabled_ui(!locked, |ui| ui.checkbox(&mut f.agree, t));
                }
                egui::ScrollArea::vertical().id_salt("share_status").max_height(150.0).show(ui, |ui| {
                    if !f.run.busy && f.run.outcome.is_none() {
                        for p in &probs {
                            ui.label(RichText::new(format!("• {p}")).small().color(WARN));
                        }
                    }
                    if f.run.busy {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(&f.run.step);
                        });
                    }
                    if let Some(pr) = &f.run.pr {
                        if ui.link(format!("Pull request #{} on GitHub", pr.number)).clicked() {
                            act.push(Act::OpenUrl(pr.url.clone()));
                        }
                    }
                    if let Some(o) = &f.run.outcome {
                        outcome_ui(ui, o, f.kind);
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let deleting = matches!(f.kind, Kind::DeleteCell | Kind::DeleteProgram);
                    let label = match f.kind {
                        Kind::Share => "Send",
                        Kind::EditCell | Kind::EditProgram => "Send changes",
                        _ => "Delete",
                    };
                    let fill = if deleting { Color32::from_rgb(190, 60, 60) } else { Color32::from_rgb(40, 150, 80) };
                    let can = probs.is_empty() && !locked;
                    if ui.add_enabled(can, egui::Button::new(RichText::new(label).color(Color32::WHITE)).fill(fill)).clicked() {
                        act.push(Act::Send);
                    }
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                });
            });
        if open && !close {
            self.share.form = Some(f);
        }
        for a in act {
            match a {
                Act::SignIn => self.share_sign_in(ctx),
                Act::CancelSignIn => self.share.cancel.store(true, Ordering::Relaxed),
                Act::SignOut => self.share_sign_out(),
                Act::ChoosePhotos => {
                    if let Some(paths) = rfd::FileDialog::new().add_filter("Photo", &PHOTO_EXT).pick_files() {
                        self.share_add_photos(ctx, paths);
                    }
                }
                Act::ReplacePhoto(k) => {
                    // Only the window's list changes; the library keeps its own photos.
                    if let Some(path) = rfd::FileDialog::new().add_filter("Photo", &PHOTO_EXT).pick_file() {
                        let job = match self.share.form.as_mut() {
                            Some(f) => replace_photo(f, k, path, &mut self.share.next_id),
                            None => None,
                        };
                        self.share_read(ctx, job.into_iter().collect(), photo_ready);
                    }
                }
                Act::Send => self.share_send(ctx),
                Act::OpenUrl(u) => {
                    if u.starts_with("https://github.com/") {
                        crate::firmware::open_url(&u);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::celldb::DbProgram;

    fn have(paths: &[&str]) -> Vec<(String, String)> {
        paths.iter().enumerate().map(|(i, p)| (p.to_string(), format!("{:040x}", i + 1))).collect()
    }

    /// (path, what happens) for each change: "new", "blob <sha>" or "delete".
    fn view(c: &[Change]) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = c
            .iter()
            .map(|c| {
                let what = match &c.content {
                    None => "delete".to_string(),
                    Some(Content::Bytes(_)) => "new".to_string(),
                    Some(Content::Blob(s)) => format!("blob {}", s.trim_start_matches('0')),
                };
                (c.path.clone(), what)
            })
            .collect();
        v.sort();
        v
    }

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        v.sort();
        v
    }

    #[test]
    fn slugs_and_file_names() {
        assert_eq!(cell_slug("Panasonic", "eneloop BK-3MCDE"), "panasonic-eneloop-bk-3mcde");
        assert_eq!(slugify("  Charge 0.5C!! ", 40), "charge-0-5c");
        assert_eq!(slugify("Ünïcode -- only", 40), "n-code-only");
        assert_eq!(slugify("***", 40), "");
        let long = slugify(&"ab ".repeat(40), 40);
        assert!(long.len() <= 40 && !long.ends_with('-') && crate::celldb::safe_slug(&long));
        assert_eq!(program_file("jacquestot", "Charge 0.5C"), "jacquestot--charge-0-5c.json");
        for s in ["Samsung INR18650-25R", "a", "x--y", "Ⅻ 18650 (blue)"] {
            let g = cell_slug(s, "1");
            assert!(crate::celldb::safe_slug(&g), "{s} → {g}");
        }
    }

    #[test]
    fn texts_are_checked_like_the_database() {
        assert!(text_problem("Brand", "Panasonic", 1, 60).is_none());
        assert!(text_problem("Brand", "", 1, 60).is_some());
        assert!(text_problem("Brand", "   ", 1, 60).is_some());
        assert!(text_problem("Brand", &"é".repeat(60), 1, 60).is_none()); // characters, not bytes
        assert!(text_problem("Brand", &"a".repeat(61), 1, 60).is_some());
        assert!(text_problem("Note", "", 0, 300).is_none());
        assert!(text_problem("Note", "two\nlines", 0, 300).is_some());
        assert!(text_problem("Note", "zero\u{200B}width", 0, 300).is_some());
    }

    #[test]
    fn new_cell_files() {
        let plan = Plan {
            new_cell: true,
            cell: Some(b"{}".to_vec()),
            photos: Some(vec![PhotoSrc::New(vec![1]), PhotoSrc::New(vec![2])]),
            program: Some(("me--charge.json".into(), b"{}".to_vec())),
            ..Default::default()
        };
        let c = build_changes("brand-model", &[], &plan).unwrap();
        assert_eq!(
            view(&c),
            pairs(&[
                ("cells/brand-model/cell.json", "new"),
                ("cells/brand-model/photos/1.jpg", "new"),
                ("cells/brand-model/photos/2.jpg", "new"),
                ("cells/brand-model/programs/me--charge.json", "new"),
            ])
        );
        // Someone added the same cell meanwhile.
        assert!(build_changes("brand-model", &have(&["cell.json"]), &plan).is_err());
    }

    #[test]
    fn add_program_to_a_cell() {
        let h = have(&["cell.json", "photos/1.jpg", "programs/other--charge.json"]);
        let plan = Plan { program: Some(("me--charge.json".into(), b"{}".to_vec())), ..Default::default() };
        assert_eq!(view(&build_changes("c", &h, &plan).unwrap()), pairs(&[("cells/c/programs/me--charge.json", "new")]));
        // Same name again: refused, not overwritten.
        let h2 = have(&["cell.json", "photos/1.jpg", "programs/me--charge.json"]);
        assert!(build_changes("c", &h2, &plan).is_err());
        // The cell is gone from the database.
        assert!(build_changes("c", &[], &plan).is_err());
    }

    #[test]
    fn edit_cell_renumbers_photos() {
        // photos/1.png (sha 2) is removed, photos/2.jpg (sha 3) moves to 1, a new one becomes 2.
        let h = have(&["cell.json", "photos/1.png", "photos/2.jpg", "programs/me--a.json"]);
        let plan = Plan {
            cell: Some(b"{}".to_vec()),
            photos: Some(vec![PhotoSrc::Keep("photos/2.jpg".into()), PhotoSrc::New(vec![9])]),
            ..Default::default()
        };
        assert_eq!(
            view(&build_changes("c", &h, &plan).unwrap()),
            pairs(&[
                ("cells/c/cell.json", "new"),
                ("cells/c/photos/1.jpg", "blob 3"),
                ("cells/c/photos/1.png", "delete"),
                ("cells/c/photos/2.jpg", "new"),
            ])
        );
        // Photos left as they were give no change at all.
        let same = Plan { photos: Some(vec![PhotoSrc::Keep("photos/1.png".into()), PhotoSrc::Keep("photos/2.jpg".into())]), ..Default::default() };
        assert!(build_changes("c", &h, &same).unwrap().is_empty());
        // A kept photo that is no longer there.
        let gone = Plan { photos: Some(vec![PhotoSrc::Keep("photos/5.jpg".into())]), ..Default::default() };
        assert!(build_changes("c", &h, &gone).is_err());
    }

    #[test]
    fn edit_program_with_and_without_rename() {
        let h = have(&["cell.json", "photos/1.jpg", "programs/me--old.json"]);
        let same = Plan { program: Some(("me--old.json".into(), b"{}".to_vec())), remove: Some("me--old.json".into()), ..Default::default() };
        assert_eq!(view(&build_changes("c", &h, &same).unwrap()), pairs(&[("cells/c/programs/me--old.json", "new")]));
        let renamed = Plan { program: Some(("me--new.json".into(), b"{}".to_vec())), remove: Some("me--old.json".into()), ..Default::default() };
        assert_eq!(
            view(&build_changes("c", &h, &renamed).unwrap()),
            pairs(&[("cells/c/programs/me--new.json", "new"), ("cells/c/programs/me--old.json", "delete")])
        );
    }

    #[test]
    fn delete_program_and_cell() {
        let h = have(&["cell.json", "photos/1.jpg", "programs/me--a.json", "programs/me--b.json"]);
        let one = Plan { remove: Some("me--b.json".into()), ..Default::default() };
        assert_eq!(view(&build_changes("c", &h, &one).unwrap()), pairs(&[("cells/c/programs/me--b.json", "delete")]));
        let missing = Plan { remove: Some("me--x.json".into()), ..Default::default() };
        assert!(build_changes("c", &h, &missing).is_err());
        let all = Plan { delete_cell: true, ..Default::default() };
        let c = build_changes("c", &h, &all).unwrap();
        assert_eq!(c.len(), 4);
        assert!(c.iter().all(|c| c.content.is_none() && c.path.starts_with("cells/c/")));
    }

    #[test]
    fn json_files_have_the_known_fields() {
        let cell = to_json(&CellJson { brand: "B", model: "M", size: "AA", batt_type: 6, capacity_mah: 2000, note: "", submitted_by: "me" });
        let v: serde_json::Value = serde_json::from_slice(&cell).unwrap();
        let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys.len(), 7);
        for k in ["brand", "model", "size", "batt_type", "capacity_mah", "note", "submitted_by"] {
            assert!(keys.contains(&k), "{k}");
        }
        let p = to_json(&ProgramJson { name: "Charge", note: "", program: &Program::default() });
        let v: serde_json::Value = serde_json::from_slice(&p).unwrap();
        assert_eq!(v.as_object().unwrap().len(), 3);
        assert_eq!(v["program"].as_object().unwrap().len(), 18); // every field of Program
        assert!(p.len() < 8 * 1024);
    }

    fn db_cell(slug: &str, by: &str, programs: &[&str]) -> DbCell {
        DbCell {
            slug: slug.into(),
            brand: "B".into(),
            model: "M".into(),
            size: "AA".into(),
            batt_type: 0,
            capacity_mah: 2000,
            note: String::new(),
            submitted_by: by.into(),
            photos: vec!["photos/1.jpg".into()],
            programs: programs
                .iter()
                .map(|f| DbProgram {
                    file: f.to_string(),
                    by: f.split("--").next().unwrap().into(),
                    name: "P".into(),
                    note: String::new(),
                    program: Program::default(),
                })
                .collect(),
        }
    }

    #[test]
    fn local_checks() {
        let cells = vec![db_cell("b-m", "me", &["me--p.json", "other--q.json"])];
        let mut f = Form::new(Kind::Share);
        f.program = Program::default();
        f.batt_type = 0;
        let p = problems(&f, None, &cells);
        assert!(p.iter().any(|p| p.contains("Sign in")));
        assert!(p.iter().any(|p| p.contains("Brand")));
        assert!(p.iter().any(|p| p.contains("photo")));
        assert!(p.iter().any(|p| p.contains("confirmation")));
        // Complete except for the photos.
        f.brand = "Brand".into();
        f.model = "Model 2".into();
        f.size = "18650".into();
        f.capacity = 2500;
        f.name = "Charge 1A".into();
        f.agree = true;
        assert_eq!(problems(&f, Some("me"), &cells), vec!["Add at least one photo of the cell with its label readable".to_string()]);
        // An existing cell needs no photos, but the slug of the new cell must not exist yet.
        f.brand = "B".into();
        f.model = "M".into();
        assert!(problems(&f, Some("me"), &cells).iter().any(|p| p.contains("already in the community database")));
        f.new_cell = false;
        f.slug = Some("b-m".into());
        assert!(problems(&f, Some("me"), &cells).is_empty());
        // Settings outside the charger's limits.
        f.program.charge_current = 3500;
        assert!(problems(&f, Some("me"), &cells).iter().any(|p| p.contains("limits")));
        f.program = Program::default();
        // Same program name as an own program in that cell.
        f.name = "p".into();
        assert!(problems(&f, Some("me"), &cells).iter().any(|p| p.contains("already shared")));

        // Deleting: not a cell with programs of others; not someone else's program.
        let del = Form::from_cell(Kind::DeleteCell, &cells[0]);
        assert!(problems(&del, Some("me"), &cells).iter().any(|p| p.contains("Programs of others")));
        let mut dp = Form::from_cell(Kind::DeleteProgram, &cells[0]);
        dp.file = Some("other--q.json".into());
        assert!(problems(&dp, Some("me"), &cells).iter().any(|p| p.contains("Only the person")));
        dp.file = Some("me--p.json".into());
        assert!(problems(&dp, Some("me"), &cells).is_empty());

        // An edit with nothing changed.
        let mut e = Form::from_cell(Kind::EditCell, &cells[0]);
        e.orig = e.fingerprint();
        e.agree = true;
        assert_eq!(problems(&e, Some("me"), &cells), vec!["Nothing has been changed yet".to_string()]);
        e.cell_note = "Blue wrap".into();
        assert!(problems(&e, Some("me"), &cells).is_empty());
        assert!(problems(&e, Some("other"), &cells).iter().any(|p| p.contains("Only the person")));
    }

    fn noisy(w: u32, h: u32) -> image::RgbImage {
        let mut seed: u32 = 12345;
        image::RgbImage::from_fn(w, h, |x, y| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let n = (seed >> 24) as u8;
            image::Rgb([(x % 256) as u8 ^ n, (y % 256) as u8 ^ n.rotate_left(3), n])
        })
    }

    fn jpeg(img: &image::RgbImage, q: u8) -> Vec<u8> {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q).encode_image(img).unwrap();
        out
    }

    /// The JPEG with an EXIF block (orientation and a fake GPS marker) after SOI.
    fn with_exif(jpg: &[u8], orientation: u16) -> Vec<u8> {
        let mut tiff = b"MM\0\x2a\0\0\0\x08".to_vec();
        tiff.extend([0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1]);
        tiff.extend(orientation.to_be_bytes());
        tiff.extend([0, 0, 0, 0, 0, 0]);
        tiff.extend(b"GPS-LOCATION-52.37N-4.89E");
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend(tiff);
        let mut out = jpg[..2].to_vec();
        out.extend([0xFF, 0xE1]);
        out.extend(((app1.len() + 2) as u16).to_be_bytes());
        out.extend(app1);
        out.extend(&jpg[2..]);
        out
    }

    fn contains(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn photos_are_shrunk_and_lose_exif() {
        let src = with_exif(&jpeg(&noisy(2400, 1800), 95), 1);
        assert!(contains(&src, b"Exif") && contains(&src, b"GPS-LOCATION"));
        assert!(src.len() > MAX_PHOTO_BYTES);
        let out = shrink_photo(&src).unwrap();
        assert!(out.len() <= MAX_PHOTO_BYTES, "{} bytes", out.len());
        assert_eq!(&out[..3], b"\xff\xd8\xff");
        assert!(!contains(&out, b"Exif") && !contains(&out, b"GPS-LOCATION"));
        let back = image::load_from_memory(&out).unwrap();
        assert!(back.width() <= 1600 && back.width() * 3 == back.height() * 4, "{}×{}", back.width(), back.height());
    }

    #[test]
    fn photos_are_turned_upright() {
        // Orientation 6: the camera was turned; the saved picture is 40×20, upright it is 20×40.
        let src = with_exif(&jpeg(&noisy(40, 20), 90), 6);
        let back = image::load_from_memory(&shrink_photo(&src).unwrap()).unwrap();
        assert_eq!((back.width(), back.height()), (20, 40));
        // A PNG becomes a JPEG.
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(noisy(30, 30)).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        assert_eq!(&shrink_photo(&png).unwrap()[..3], b"\xff\xd8\xff");
        assert!(shrink_photo(b"not a photo").is_err());
    }

    fn guess(name: &str, note: &str) -> (String, String, String, String) {
        let mut p = Program::default();
        p.set_type(6);
        p.set_charge_current(950);
        let g = guess_cell(name, note, &p);
        (g.brand, g.model, g.size, g.name)
    }

    fn g4(b: &str, m: &str, s: &str, n: &str) -> (String, String, String, String) {
        (b.into(), m.into(), s.into(), n.into())
    }

    #[test]
    fn the_cell_is_guessed_from_the_name() {
        let charge = "Charge 0.95 A";
        assert_eq!(guess("Panasonic eneloop BK-3MCDE (AA) (2)", ""), g4("Panasonic", "eneloop BK-3MCDE", "AA", charge));
        assert_eq!(guess("Panasonic eneloop BK-3MCDE (AA)", ""), g4("Panasonic", "eneloop BK-3MCDE", "AA", charge));
        assert_eq!(guess("18650 LiIon charge", ""), g4("", "", "18650", charge));
        assert_eq!(guess("GP 80AAAHCL (Ni-MH AAA HRM03)", ""), g4("GP", "80AAAHCL", "AAA", charge));
        assert_eq!(guess("Eneloop AA charge", ""), g4("Panasonic", "eneloop", "AA", charge));
        assert_eq!(guess("Samsung INR18650-25R – Charge 1A", ""), g4("Samsung", "INR18650-25R", "18650", charge));
        assert_eq!(guess("samsung 25R (INR18650-25R) 0.5C", ""), g4("Samsung", "25R", "18650", charge));
        assert_eq!(guess("AmazonBasics AA 2000mAh", ""), g4("Amazon Basics", "", "AA", charge));
        assert_eq!(guess("amazon basics High Capacity AAA", ""), g4("Amazon Basics", "High Capacity", "AAA", charge));
        assert_eq!(guess("Molicel P42A Li-ion 21700 capacity test", ""), g4("Molicel", "P42A", "21700", charge));
        assert_eq!(guess("Ikea Ladda AAA", ""), g4("IKEA", "Ladda", "AAA", charge));
        assert_eq!(guess("Varta Baby (C)", ""), g4("Varta", "Baby", "C", charge));
        assert_eq!(guess("Duracell size D", ""), g4("Duracell", "", "D", charge));
        assert_eq!(guess("Ansmann C-cell", ""), g4("Ansmann", "", "C", charge));
    }

    #[test]
    fn unclear_names_are_left_empty() {
        // No brand and no size: the name is the program's own.
        assert_eq!(guess("My fast charge", ""), g4("", "", "", "My fast charge"));
        // C and D only next to "size" / "cell" or as "(C)".
        assert_eq!(guess("Vitamin C charge", ""), g4("", "", "", "Vitamin C charge"));
        assert_eq!(guess("Varta C 3000", ""), g4("Varta", "C 3000", "", "Charge 0.95 A"));
        // AA does not match inside AAA or a model code, and two sizes are left open.
        assert_eq!(guess("GP 80AAAHCL", "").2, "");
        assert_eq!(guess("Xtar AA/AAA charge", "").2, "");
        assert_eq!(guess("Samsung 25R", "for AA and 18650 cells").2, "");
        // The note helps with the size, not with the brand or model.
        assert_eq!(guess("Slow charge", "For the Eneloop AA cells in the remote"), g4("", "", "AA", "Slow charge"));
        assert_eq!(guess("Keeppower 3500", "spare 18650 for the torch"), g4("Keeppower", "3500", "18650", "Charge 0.95 A"));
        // Sizes and model codes.
        assert_eq!(sizes_named("INR21700-50E"), vec!["21700"]);
        assert_eq!(sizes_named("Varta 56706 (AAAA)"), vec!["AAAA"]);
        assert!(sizes_named("HR6 1.2V 2000mAh").is_empty());
    }

    #[test]
    fn program_names_from_the_mode() {
        let mut p = Program::default();
        p.set_type(0);
        p.set_charge_current(1000);
        assert_eq!(mode_label(&p), "Charge 1 A");
        p.set_mode(crate::protocol::MODE_STORAGE);
        p.charge_end_v = 3800;
        assert_eq!(mode_label(&p), "Storage 3.80 V");
        p.set_discharge_current(500);
        p.set_mode(crate::protocol::MODE_DISCHARGE);
        assert_eq!(mode_label(&p), "Discharge 0.5 A");
        p.set_mode(1);
        assert_eq!(mode_label(&p), "Refresh");
        p.set_type(3);
        p.set_mode(crate::protocol::MODE_BREAKIN);
        assert_eq!(mode_label(&p), "Break-in");
        p.set_mode(crate::protocol::MODE_CYCLE);
        assert!(mode_label(&p).starts_with("Cycle "));
    }

    #[test]
    fn a_known_cell_is_found() {
        let mut c = db_cell("panasonic-eneloop-bk-3mcde", "me", &["me--p.json"]);
        (c.brand, c.model, c.batt_type) = ("Panasonic".into(), "eneloop BK-3MCDE".into(), 6);
        let cells = vec![c];
        let mut f = Form::new(Kind::Share);
        (f.brand, f.model, f.batt_type) = ("PANASONIC".into(), "Eneloop bk-3mcde".into(), 6);
        assert!(known_cell(&f, &cells).is_some());
        f.model = "eneloop BK 3MCDE".into(); // same folder name
        assert!(known_cell(&f, &cells).is_some());
        f.batt_type = 3; // another battery type
        assert!(known_cell(&f, &cells).is_none());
        (f.batt_type, f.brand) = (6, String::new());
        assert!(known_cell(&f, &cells).is_none());
    }

    /// A photo in the window, ready to send (as after "Add photos…").
    fn ready_photo(ctx: &egui::Context, id: u64, path: &Path) -> PhotoItem {
        let (jpeg, thumb) = photo_ready(path).unwrap();
        PhotoItem::New { id, name: "cell.png".into(), state: NewPhoto::Ready { jpeg, tex: ctx.load_texture(format!("test-{id}"), thumb, egui::TextureOptions::LINEAR) } }
    }

    #[test]
    fn library_photos_start_the_share_form() {
        let dir = std::env::temp_dir().join(format!("mc3000-share-lib-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let a = crate::library::store_photo(&dir, &jpeg(&noisy(400, 300), 80)).unwrap();
        let b = crate::library::store_photo(&dir, &jpeg(&noisy(300, 400), 80)).unwrap();
        let s = Saved {
            name: "Panasonic eneloop BK-3MCDE (AA)".into(),
            note: String::new(),
            program: Program::default(),
            origin: None,
            photos: vec![a.clone(), "gone.jpg".into(), "../x.jpg".into(), b.clone()],
        };
        // Only the photos that are there, in order.
        let paths = library_photos(&s, &dir);
        assert_eq!(paths, vec![dir.join(&a), dir.join(&b)]);
        let mut f = Form::new(Kind::Share);
        let mut next = 10;
        let jobs = photo_jobs(&mut f, paths, &mut next);
        assert_eq!(jobs.iter().map(|j| j.0).collect::<Vec<_>>(), vec![10, 11]);
        assert!(f.photos.iter().all(|p| matches!(p, PhotoItem::New { state: NewPhoto::Busy, .. })) && f.photos.len() == 2);
        // They were made ready when added, so they are sent as they are.
        let (bytes, thumb) = library_photo(&jobs[0].1).unwrap();
        assert_eq!(bytes, std::fs::read(dir.join(&a)).unwrap());
        assert!(thumb.size[0] <= 240 && thumb.size[1] <= 240);
        // Never more than the database takes.
        let many: Vec<PathBuf> = (0..8).map(|_| dir.join(&a)).collect();
        photo_jobs(&mut f, many, &mut next);
        assert_eq!(f.photos.len(), MAX_PHOTOS);
        // Replacing a filled-in library photo: same place, a new id, the library file untouched.
        let other = dir.join("other.png");
        image::RgbImage::new(20, 20).save(&other).unwrap();
        let (id, p) = replace_photo(&mut f, 0, other.clone(), &mut next).unwrap();
        assert_eq!(p, other);
        assert!(matches!(&f.photos[0], PhotoItem::New { id: i, name, state: NewPhoto::Busy } if *i == id && name == "other.png"));
        assert!(matches!(&f.photos[1], PhotoItem::New { id: 11, .. }));
        assert_eq!(f.photos.len(), MAX_PHOTOS);
        assert!(dir.join(&a).is_file());
        // A cell's own photo in Edit cell is replaced in its place too; no place, no job.
        let mut e = Form::new(Kind::EditCell);
        e.photos = vec![PhotoItem::Keep("photos/1.jpg".into()), PhotoItem::Keep("photos/2.jpg".into())];
        assert!(replace_photo(&mut e, 0, other.clone(), &mut next).is_some());
        assert!(matches!(&e.photos[0], PhotoItem::New { .. }) && matches!(&e.photos[1], PhotoItem::Keep(p) if p == "photos/2.jpg"));
        assert!(replace_photo(&mut e, 2, other, &mut next).is_none());
        assert!(replace_photo(&mut e, 1, dir.join("notes.txt"), &mut next).is_none());
        assert!(matches!(&e.photos[1], PhotoItem::New { state: NewPhoto::Failed(_), .. }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn test_png(dir: &Path) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let png = dir.join("cell.png");
        image::RgbImage::from_fn(800, 600, |x, y| image::Rgb([(x / 4) as u8, (y / 3) as u8, 160])).save(&png).unwrap();
        png
    }

    #[test]
    fn jobs_from_the_form() {
        let dir = std::env::temp_dir().join(format!("mc3000-share-test-{}", std::process::id()));
        let ctx = egui::Context::default();
        let mut f = Form::new(Kind::Share);
        f.brand = " ZZ ".into();
        f.model = "E2E 1".into();
        f.size = "AA".into();
        f.capacity = 2000;
        f.name = "Charge 0.5C".into();
        f.photos.push(ready_photo(&ctx, 1, &test_png(&dir)));
        let job = make_job(&f, "me", None, 7).unwrap();
        assert_eq!((job.id, job.slug.as_str(), job.title.as_str()), (7, "zz-e2e-1", "Add cell ZZ E2E 1"));
        assert!(job.plan.new_cell && job.plan.cell.is_some());
        assert!(matches!(job.plan.photos.as_deref(), Some([PhotoSrc::New(b)]) if b.len() <= MAX_PHOTO_BYTES));
        assert_eq!(job.plan.program.as_ref().unwrap().0, "me--charge-0-5c.json");
        let cell: serde_json::Value = serde_json::from_slice(job.plan.cell.as_ref().unwrap()).unwrap();
        assert_eq!((cell["brand"].as_str(), cell["submitted_by"].as_str()), (Some("ZZ"), Some("me")));
        let c = db_cell("zz-e2e-1", "me", &["me--charge-0-5c.json"]);
        let job = make_job(&Form::from_cell(Kind::DeleteCell, &c), "me", Some(&c), 8).unwrap();
        assert!(job.plan.delete_cell && job.plan.cell.is_none() && job.plan.program.is_none());
        assert!(make_job(&Form::new(Kind::SignIn), "me", None, 9).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// End to end against a real database repository, with the same functions as the window
    /// (`problems`, `make_job`, `submit`, `follow`). Makes five pull requests. Run with:
    /// `MC3000_GITHUB_TOKEN=… MC3000_CELLS_REPO=owner/name cargo test e2e_submit_edit_delete -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn e2e_submit_edit_delete() {
        let set = |k: &str| std::env::var(k).map_or(false, |v| !v.trim().is_empty());
        if !set("MC3000_GITHUB_TOKEN") || !set("MC3000_CELLS_REPO") {
            println!("e2e_submit_edit_delete skipped: set MC3000_GITHUB_TOKEN and MC3000_CELLS_REPO (owner/name)");
            return;
        }
        let (o, n) = github::repo();
        let login = match github::Gh::connect() {
            Ok(g) => g.login,
            Err(e) => panic!("sign-in with MC3000_GITHUB_TOKEN failed: {}", e.text),
        };
        println!("e2e on {o}/{n} as {login}");
        let ctx = egui::Context::default();
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let step = |s: &str| println!("    {s}");
        let mut next = 0;
        // What the window's Send button does, then wait for the check.
        let mut send = |what: &str, f: &Form, cell: Option<&DbCell>| -> Outcome {
            next += 1;
            let job = make_job(f, &login, cell, next).unwrap_or_else(|e| panic!("{what}: {e}"));
            match submit(&job, &step) {
                Ok(Some((gh, pr))) => {
                    println!("{what}: pull request #{} {}", pr.number, pr.url);
                    let o = follow(&gh, &pr, &step);
                    println!("{what}: #{} → {o:?}", pr.number);
                    o
                }
                Ok(None) => panic!("{what}: nothing to send"),
                Err(e) => panic!("{what}: {}", e.text),
            }
        };

        // a. A new cell with one photo and one program.
        let model = format!("E2E {secs}");
        let mut prog = Program::default();
        prog.set_type(6);
        prog.capacity = 2000;
        prog.set_charge_current(1000);
        prog.set_discharge_current(400);
        let mut f = Form::new(Kind::Share);
        f.brand = "ZZ".into();
        f.model = model.clone();
        f.size = "AA".into();
        f.capacity = 2000;
        f.cell_note = "End-to-end test of MC3000 Monitor; the test deletes it again.".into();
        f.batt_type = 6;
        f.program = prog.clone();
        f.name = "Charge 0.5C".into();
        f.agree = true;
        let dir = std::env::temp_dir().join(format!("mc3000-e2e-{secs}"));
        f.photos.push(ready_photo(&ctx, 1, &test_png(&dir)));
        assert_eq!(problems(&f, Some(login.as_str()), &[]), Vec::<String>::new(), "a. local check");
        assert!(matches!(send("a. new cell", &f, None), Outcome::Merged), "a. new cell was not merged");
        let slug = cell_slug("ZZ", &model);
        // The cell as the index shows it after a merge.
        let program = |name: &str, p: &Program| DbProgram { file: program_file(&login, name), by: login.clone(), name: name.into(), note: String::new(), program: p.clone() };
        let mut cell = DbCell {
            slug: slug.clone(),
            brand: "ZZ".into(),
            model: model.clone(),
            size: "AA".into(),
            batt_type: 6,
            capacity_mah: 2000,
            note: f.cell_note.clone(),
            submitted_by: login.clone(),
            photos: vec!["photos/1.jpg".into()],
            programs: vec![program("Charge 0.5C", &prog)],
        };

        // b. A second program for that cell.
        let mut p2 = prog.clone();
        p2.set_mode(crate::protocol::MODE_CYCLE);
        let mut f = Form::new(Kind::Share);
        f.new_cell = false;
        f.slug = Some(slug.clone());
        f.batt_type = 6;
        f.program = p2.clone();
        f.name = "Capacity test".into();
        f.agree = true;
        assert_eq!(problems(&f, Some(login.as_str()), std::slice::from_ref(&cell)), Vec::<String>::new(), "b. local check");
        assert!(matches!(send("b. add a program", &f, Some(&cell)), Outcome::Merged), "b. program was not merged");
        cell.programs.push(program("Capacity test", &p2));

        // c. Change the cell's note.
        let mut f = Form::from_cell(Kind::EditCell, &cell);
        f.orig = f.fingerprint();
        f.cell_note = "Changed by the end-to-end test.".into();
        f.agree = true;
        assert_eq!(problems(&f, Some(login.as_str()), std::slice::from_ref(&cell)), Vec::<String>::new(), "c. local check");
        assert!(matches!(send("c. edit the cell", &f, Some(&cell)), Outcome::Merged), "c. edit was not merged");
        cell.note = f.cell_note.clone();

        // d. A program the check must refuse: charge end voltage above the Eneloop maximum.
        // The app's own check stops it; the test sends it anyway.
        let mut bad = prog.clone();
        bad.charge_end_v = 2500;
        let mut f = Form::new(Kind::Share);
        f.new_cell = false;
        f.slug = Some(slug.clone());
        f.batt_type = 6;
        f.program = bad;
        f.name = "Too high".into();
        f.agree = true;
        assert!(problems(&f, Some(login.as_str()), std::slice::from_ref(&cell)).iter().any(|p| p.contains("limits")), "d. the app's own check should stop this");
        match send("d. refused program", &f, Some(&cell)) {
            Outcome::Rejected(lines) => {
                for l in &lines {
                    println!("    REJECTED: {l}");
                }
                assert!(!lines.is_empty(), "d. closed, but no REJECTED: line was read");
            }
            o => panic!("d. expected a refusal, got {o:?}"),
        }

        // e. Delete the cell.
        let f = Form::from_cell(Kind::DeleteCell, &cell);
        assert_eq!(problems(&f, Some(login.as_str()), std::slice::from_ref(&cell)), Vec::<String>::new(), "e. local check");
        assert!(matches!(send("e. delete the cell", &f, Some(&cell)), Outcome::Merged), "e. delete was not merged");
        let _ = std::fs::remove_dir_all(&dir);
        println!("e2e done: cells/{slug} was added, changed and deleted; one refusal was read");
    }
}
