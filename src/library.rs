//! The person's own program library, stored as JSON in Application Support.

use crate::protocol::{Program, MODE_CYCLE, MODE_STORAGE};
use crate::safety::SafetySettings;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Saved {
    pub name: String,
    #[serde(default)]
    pub note: String,
    pub program: Program,
    /// Set when the program came from the open cell database.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
    /// Photos of the cell: file names in `photo_dir()`. A copy of a program shares them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub photos: Vec<String>,
}

/// Where a program from the cell database came from, and whether the person has checked it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    /// Slug of the cell in the database.
    pub cell: String,
    /// Login of whoever shared the program.
    pub by: String,
    #[serde(default)]
    pub checked: bool,
}

impl Saved {
    /// A program from the database that the person has not marked as checked yet.
    pub fn unchecked(&self) -> bool {
        self.origin.as_ref().map_or(false, |o| !o.checked)
    }
}

#[derive(Default, Serialize, Deserialize)]
pub struct Library {
    pub programs: Vec<Saved>,
}

pub fn data_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home)
        .join("Library")
        .join("Application Support")
        .join("MC3000 Monitor")
}

fn file() -> PathBuf {
    data_dir().join("programs.json")
}

/// Most photos a library program keeps.
pub const MAX_PHOTOS: usize = 5;

/// Where the photos of library programs are kept: copies made by the app, the originals are
/// left alone.
pub fn photo_dir() -> PathBuf {
    data_dir().join("photos")
}

/// A photo file name as the app makes them: no folders, nothing hidden.
pub fn photo_name_ok(n: &str) -> bool {
    n.len() <= 64 && n.ends_with(".jpg") && !n.starts_with('.') && n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// Keeps `jpeg` in `dir` under a new name and returns that name.
pub fn store_photo(dir: &Path, jpeg: &[u8]) -> Result<String, String> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    for _ in 0..100 {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let name = format!("{t:x}-{:x}-{:x}.jpg", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
        let path = dir.join(&name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                return match f.write_all(jpeg) {
                    Ok(()) => Ok(name),
                    Err(e) => {
                        let _ = std::fs::remove_file(&path);
                        Err(e.to_string())
                    }
                };
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("No free file name for the photo".into())
}

/// App settings, stored in `settings.json`. Missing fields take their default, so older files keep working.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    /// Search for the charger over Bluetooth on start-up.
    pub auto_bluetooth: bool,
    pub safety: SafetySettings,
    /// The filters under the search field are open (Programs tab, Community tab).
    pub programs_filters_open: bool,
    pub community_filters_open: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        AppSettings { auto_bluetooth: true, safety: SafetySettings::default(), programs_filters_open: false, community_filters_open: false }
    }
}

fn parse_settings(s: &str) -> AppSettings {
    let mut st: AppSettings = serde_json::from_str(s).unwrap_or_default();
    st.safety.clamp();
    st
}

impl AppSettings {
    /// A missing or unreadable file gives the defaults.
    pub fn load() -> AppSettings {
        std::fs::read_to_string(data_dir().join("settings.json"))
            .map(|s| parse_settings(&s))
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let _ = std::fs::create_dir_all(data_dir());
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(data_dir().join("settings.json"), s);
        }
    }
}

/// Search for the charger over Bluetooth on start-up (on unless the person turned it off).
pub fn auto_bluetooth() -> bool {
    AppSettings::load().auto_bluetooth
}

pub fn set_auto_bluetooth(on: bool) {
    let mut st = AppSettings::load();
    st.auto_bluetooth = on;
    st.save();
}

impl Library {
    pub fn load() -> Library {
        match std::fs::read_to_string(file()) {
            Ok(s) => {
                let mut lib: Library = serde_json::from_str(&s).unwrap_or_else(|_| Library::presets());
                lib.rename_old_presets();
                // A photo file that is gone is skipped and forgotten, never an error.
                if lib.prune_photos(&photo_dir()) {
                    let _ = lib.save();
                }
                lib
            }
            Err(_) => Library::presets(),
        }
    }

    /// Earlier versions shipped Dutch preset names; give untouched presets their English name.
    fn rename_old_presets(&mut self) {
        const OLD: [(&str, &str); 5] = [
            ("18650 LiIon laden", "18650 LiIon charge"),
            ("18650 LiIon capaciteitstest", "18650 LiIon capacity test"),
            ("18650 LiIon opslag", "18650 LiIon storage"),
            ("Eneloop AA laden", "Eneloop AA charge"),
            ("NiMH AA inloop", "NiMH AA break-in"),
        ];
        for (old, new) in OLD {
            if !self.programs.iter().any(|p| p.name == new) {
                if let Some(p) = self.programs.iter_mut().find(|p| p.name == old) {
                    p.name = new.to_string();
                }
            }
        }
    }

    pub fn save(&self) -> Result<(), String> {
        std::fs::create_dir_all(data_dir()).map_err(|e| e.to_string())?;
        let s = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(file(), s).map_err(|e| e.to_string())
    }

    pub fn presets() -> Library {
        let mut li = Program::default();
        li.capacity = 2500;
        li.set_charge_current(1250);
        li.set_discharge_current(500);

        let mut li_cycle = li.clone();
        li_cycle.set_mode(MODE_CYCLE);
        li_cycle.cycle_count = 1;
        li_cycle.cycle_mode = 1;

        let mut li_store = li.clone();
        li_store.set_mode(MODE_STORAGE);

        let mut eneloop = Program::default();
        eneloop.set_type(6);
        eneloop.capacity = 1900;
        eneloop.set_charge_current(950);
        eneloop.set_discharge_current(380);

        let mut nimh_breakin = Program::default();
        nimh_breakin.set_type(3);
        nimh_breakin.capacity = 2000;
        nimh_breakin.set_mode(2);
        nimh_breakin.set_charge_current(200);
        nimh_breakin.set_discharge_current(400);

        let s = |name: &str, p: Program| Saved { name: name.into(), note: String::new(), program: p, origin: None, photos: Vec::new() };
        Library {
            programs: vec![
                s("18650 LiIon charge", li),
                s("18650 LiIon capacity test", li_cycle),
                s("18650 LiIon storage", li_store),
                s("Eneloop AA charge", eneloop),
                s("NiMH AA break-in", nimh_breakin),
            ],
        }
    }

    /// Deletes the photo files in `names` that no program uses any more.
    pub fn drop_unused(&self, dir: &Path, names: &[String]) {
        for n in names {
            if photo_name_ok(n) && !self.programs.iter().any(|p| p.photos.contains(n)) {
                let _ = std::fs::remove_file(dir.join(n));
            }
        }
    }

    /// Forgets photos whose file is gone or whose name is not one the app makes. True when
    /// something was forgotten.
    pub fn prune_photos(&mut self, dir: &Path) -> bool {
        let mut changed = false;
        for p in &mut self.programs {
            let n = p.photos.len();
            p.photos.retain(|f| photo_name_ok(f) && dir.join(f).is_file());
            changed |= p.photos.len() != n;
        }
        changed
    }

    /// Puts photo `new` in the place of `old` in program `i`, and deletes `old`'s file when no
    /// program uses it any more. False when program `i` does not have `old` (any more).
    pub fn replace_photo(&mut self, dir: &Path, i: usize, old: &str, new: &str) -> bool {
        let Some(k) = self.programs.get(i).and_then(|p| p.photos.iter().position(|f| f == old)) else {
            return false;
        };
        self.programs[i].photos[k] = new.to_string();
        self.drop_unused(dir, &[old.to_string()]);
        true
    }

    /// Forgets photo `name` in every program (its file is gone or unreadable) and deletes it.
    pub fn forget_photo(&mut self, dir: &Path, name: &str) {
        for p in &mut self.programs {
            p.photos.retain(|f| f != name);
        }
        self.drop_unused(dir, &[name.to_string()]);
    }

    /// The library as it is exported: photos stay on this Mac.
    pub fn for_export(&self) -> Library {
        let programs = self.programs.iter().cloned().map(|mut p| {
            p.photos.clear();
            p
        });
        Library { programs: programs.collect() }
    }

    pub fn unique_name(&self, base: &str) -> String {
        if !self.programs.iter().any(|p| p.name == base) {
            return base.to_string();
        }
        (2..)
            .map(|i| format!("{base} ({i})"))
            .find(|n| !self.programs.iter().any(|p| &p.name == n))
            .unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_library_without_origin_loads() {
        let old = r#"{"programs":[{"name":"A","program":{"batt_type":0,"capacity":2000,"mode":0,"charge_current":1000,"discharge_current":500,"discharge_end_v":3000,"charge_end_v":4200,"charge_end_current":100,"discharge_end_current":250,"cycle_count":1,"rest_min":10,"cycle_mode":0,"peak_sense_mv":5,"trickle_ma":0,"restart_v":4150,"cut_temp_c":45,"cut_time_min":600}}]}"#;
        let lib: Library = serde_json::from_str(old).unwrap();
        assert_eq!(lib.programs.len(), 1);
        assert!(lib.programs[0].origin.is_none());
        assert!(!lib.programs[0].unchecked());
        assert!(lib.programs[0].photos.is_empty());
    }

    #[test]
    fn origin_round_trips_and_is_left_out_when_absent() {
        let mut s = Saved { name: "x".into(), note: String::new(), program: Program::default(), origin: None, photos: Vec::new() };
        assert!(!serde_json::to_string(&s).unwrap().contains("origin"));
        s.origin = Some(Origin { cell: "panasonic-eneloop".into(), by: "someone".into(), checked: false });
        let back: Saved = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.origin, s.origin);
        assert!(back.unchecked());
        // `checked` missing in the file counts as not checked.
        let o: Origin = serde_json::from_str(r#"{"cell":"a","by":"b"}"#).unwrap();
        assert!(!o.checked);
    }

    fn saved(name: &str, photos: &[&str]) -> Saved {
        let photos = photos.iter().map(|p| p.to_string()).collect();
        Saved { name: name.into(), note: String::new(), program: Program::default(), origin: None, photos }
    }

    fn temp_dir(what: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mc3000-lib-{what}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn photos_load_and_save() {
        // An empty list is not written (older files without it load: see above).
        assert!(!serde_json::to_string(&saved("a", &[])).unwrap().contains("photos"));
        let s = saved("a", &["1-2-3.jpg", "4-5-6.jpg"]);
        let back: Saved = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.photos, s.photos);
        // Export leaves them out.
        let lib = Library { programs: vec![s] };
        assert!(lib.for_export().programs[0].photos.is_empty());
        assert!(!serde_json::to_string(&lib.for_export()).unwrap().contains("photos"));
    }

    #[test]
    fn shared_photos_are_kept_until_no_program_uses_them() {
        let dir = temp_dir("shared");
        let a = store_photo(&dir, b"\xff\xd8\xffone").unwrap();
        let b = store_photo(&dir, b"\xff\xd8\xfftwo").unwrap();
        assert_ne!(a, b);
        assert!(photo_name_ok(&a) && dir.join(&a).is_file() && dir.join(&b).is_file());
        assert_eq!(std::fs::read(dir.join(&a)).unwrap(), b"\xff\xd8\xffone");
        // A program and its copy ("Copy" clones the references).
        let mut lib = Library { programs: vec![saved("p", &[&a, &b])] };
        let copy = lib.programs[0].clone();
        lib.programs.push(copy);
        // Removing a photo from one program keeps the file: the copy still uses it.
        let gone = lib.programs[0].photos.remove(0);
        lib.drop_unused(&dir, &[gone]);
        assert!(dir.join(&a).is_file());
        // Deleting the copy: `a` is used by nobody now, `b` still by the first program.
        let removed = lib.programs.remove(1);
        lib.drop_unused(&dir, &removed.photos);
        assert!(!dir.join(&a).exists());
        assert!(dir.join(&b).is_file());
        let removed = lib.programs.remove(0);
        lib.drop_unused(&dir, &removed.photos);
        assert!(!dir.join(&b).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_replaced_photo_keeps_its_place() {
        let dir = temp_dir("replace");
        let [a, b, c, d] = [b"\xff\xd8\xffa", b"\xff\xd8\xffb", b"\xff\xd8\xffc", b"\xff\xd8\xffd"].map(|j| store_photo(&dir, j).unwrap());
        let mut lib = Library { programs: vec![saved("p", &[&a, &b])] };
        let copy = lib.programs[0].clone();
        lib.programs.push(copy);
        // In the first program: same place, and `a` stays on disk because the copy uses it.
        assert!(lib.replace_photo(&dir, 0, &a, &c));
        assert_eq!(lib.programs[0].photos, vec![c.clone(), b.clone()]);
        assert!(dir.join(&a).is_file());
        // In the copy as well: now nobody uses `a`.
        assert!(lib.replace_photo(&dir, 1, &a, &d));
        assert_eq!(lib.programs[1].photos, vec![d.clone(), b.clone()]);
        assert!(!dir.join(&a).exists());
        // A photo the program does not have (any more) is not replaced.
        assert!(!lib.replace_photo(&dir, 0, &a, &d));
        assert!(!lib.replace_photo(&dir, 5, &b, &d));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_photos_are_skipped_and_forgotten() {
        let dir = temp_dir("missing");
        let a = store_photo(&dir, b"\xff\xd8\xffone").unwrap();
        let mut lib = Library { programs: vec![saved("p", &[&a, "gone.jpg", "../escape.jpg", ".hidden.jpg"]), saved("q", &[])] };
        assert!(lib.prune_photos(&dir));
        assert_eq!(lib.programs[0].photos, vec![a.clone()]);
        assert!(!lib.prune_photos(&dir));
        // Names that are not ours are never touched on disk.
        lib.drop_unused(&dir, &["../escape.jpg".to_string()]);
        // A photo that turns out unreadable later is forgotten everywhere.
        lib.programs[1].photos.push(a.clone());
        lib.forget_photo(&dir, &a);
        assert!(lib.programs.iter().all(|p| p.photos.is_empty()));
        assert!(!dir.join(&a).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_settings_file_keeps_default_safety() {
        let s = parse_settings("{\"auto_bluetooth\":false}");
        assert!(!s.auto_bluetooth);
        assert_eq!(s.safety, SafetySettings::default());
        assert!(!s.programs_filters_open && !s.community_filters_open, "filters start closed");
    }

    #[test]
    fn bad_settings_give_defaults() {
        assert_eq!(parse_settings("not json"), AppSettings::default());
        assert!(AppSettings::default().auto_bluetooth);
    }

    #[test]
    fn safety_values_are_clamped_on_load() {
        let s = parse_settings("{\"safety\":{\"alarm_temp_c\":5,\"max_c_rate\":9.0}}");
        assert_eq!((s.safety.alarm_temp_c, s.safety.max_c_rate), (40, 3.0));
    }

    #[test]
    fn settings_round_trip() {
        let mut s = AppSettings::default();
        s.auto_bluetooth = false;
        s.safety.auto_stop = true;
        s.community_filters_open = true;
        assert_eq!(parse_settings(&serde_json::to_string(&s).unwrap()), s);
    }
}
