//! The person's own program library, stored as JSON in Application Support.

use crate::protocol::{Program, MODE_CYCLE, MODE_STORAGE};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Saved {
    pub name: String,
    #[serde(default)]
    pub note: String,
    pub program: Program,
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

/// Search for the charger over Bluetooth on start-up (on unless the person turned it off).
pub fn auto_bluetooth() -> bool {
    std::fs::read_to_string(data_dir().join("settings.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v["auto_bluetooth"].as_bool())
        .unwrap_or(true)
}

pub fn set_auto_bluetooth(on: bool) {
    let _ = std::fs::create_dir_all(data_dir());
    let _ = std::fs::write(data_dir().join("settings.json"), serde_json::json!({ "auto_bluetooth": on }).to_string());
}

impl Library {
    pub fn load() -> Library {
        match std::fs::read_to_string(file()) {
            Ok(s) => {
                let mut lib: Library = serde_json::from_str(&s).unwrap_or_else(|_| Library::presets());
                lib.rename_old_presets();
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

        let s = |name: &str, p: Program| Saved { name: name.into(), note: String::new(), program: p };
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
