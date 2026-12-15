//! Read a battery cell's label from photos with the Claude API and suggest a program.

use crate::protocol::{Program, TYPE_NAMES};
use base64::Engine;
use serde::Deserialize;
use std::path::{Path, PathBuf};

pub const DEFAULT_MODEL: &str = "claude-sonnet-5-5";
const KEY_SERVICE: &str = "MC3000 Monitor";
const KEY_USER: &str = "anthropic-api-key";

pub fn load_key() -> Option<String> {
    if let Ok(e) = keyring::Entry::new(KEY_SERVICE, KEY_USER) {
        if let Ok(k) = e.get_password() {
            if !k.trim().is_empty() {
                return Some(k);
            }
        }
    }
    std::env::var("ANTHROPIC_API_KEY").ok().filter(|k| !k.trim().is_empty())
}

pub fn save_key(key: &str) -> Result<(), String> {
    let e = keyring::Entry::new(KEY_SERVICE, KEY_USER).map_err(|e| e.to_string())?;
    if key.trim().is_empty() {
        let _ = e.delete_credential();
        Ok(())
    } else {
        e.set_password(key.trim()).map_err(|e| e.to_string())
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct CellReading {
    #[serde(default)]
    pub brand_model: String,
    #[serde(default)]
    pub chemistry: String,
    #[serde(default)]
    pub capacity_mah: Option<u32>,
    #[serde(default)]
    pub nominal_voltage: Option<f32>,
    #[serde(default)]
    pub charge_current_ma: Option<u32>,
    #[serde(default)]
    pub discharge_current_ma: Option<u32>,
    #[serde(default)]
    pub charge_end_voltage_mv: Option<u32>,
    #[serde(default)]
    pub discharge_end_voltage_mv: Option<u32>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub confidence: String,
}

impl CellReading {
    /// Turn the reading into a program, keeping everything inside the charger's limits.
    pub fn to_program(&self, base: &Program) -> Program {
        let mut p = base.clone();
        let chem = self.chemistry.to_ascii_lowercase();
        let t = TYPE_NAMES
            .iter()
            .position(|n| n.to_ascii_lowercase() == chem)
            .or_else(|| {
                if chem.contains("lifepo") || chem.contains("lfp") {
                    Some(1)
                } else if chem.contains("hv") {
                    Some(2)
                } else if chem.contains("li") {
                    Some(0)
                } else if chem.contains("eneloop") {
                    Some(6)
                } else if chem.contains("nimh") || chem.contains("ni-mh") {
                    Some(3)
                } else {
                    None
                }
            });
        if let Some(t) = t {
            p.set_type(t as u8);
        }
        if let Some(c) = self.capacity_mah {
            p.capacity = c.min(10000) as u16;
        }
        if let Some(c) = self.charge_current_ma {
            p.set_charge_current(c.min(3000) as u16);
        }
        if let Some(c) = self.discharge_current_ma {
            p.set_discharge_current(c.min(1000) as u16);
        }
        if let Some(v) = self.charge_end_voltage_mv {
            p.charge_end_v = v.min(5000) as u16;
        }
        if let Some(v) = self.discharge_end_voltage_mv {
            p.discharge_end_v = v.min(5000) as u16;
        }
        p.clamp();
        p
    }
}

/// The start of the prompt for one photo.
const PROMPT_ONE: &str = "This photo shows a rechargeable battery cell that will be put in a SkyRC MC3000 charger.
Read the label (brand, model, chemistry, capacity, voltage, any printed charge/discharge data).
";

/// The start of the prompt for several photos of one cell.
const PROMPT_MANY: &str = "These photos all show the same rechargeable battery cell, from different sides, that will be put in a SkyRC MC3000 charger.
Read the label (brand, model, chemistry, capacity, voltage, any printed charge/discharge data) from all photos together and combine what they show into one answer.
If the photos contradict each other or seem to show different cells, say so in notes and set confidence to \"low\".
";

/// The rest of the prompt: the settings and the answer format.
const PROMPT_RULES: &str = r#"Then suggest safe charger settings for it. Supported chemistries are exactly:
LiIon, LiFe, LiHV, NiMH, NiCd, NiZn, Eneloop, RAM, LTO.
Rules: charge current between 50 and 3000 mA and normally 0.5C unless
the label states a standard charge current; discharge current between 50 and 1000 mA, normally 0.2C;
use the label's charge cut-off and discharge cut-off voltages when printed, otherwise leave them null.
Answer with ONLY one JSON object, no other text:
{"brand_model": string, "chemistry": one of the supported names, "capacity_mah": integer or null,
 "nominal_voltage": number or null, "charge_current_ma": integer or null,
 "discharge_current_ma": integer or null, "charge_end_voltage_mv": integer or null,
 "discharge_end_voltage_mv": integer or null,
 "notes": short English sentence about what you read and anything uncertain,
 "confidence": "high" | "medium" | "low"}"#;

/// Prepare a photo: convert iPhone HEIC with macOS `sips`, shrink, and encode as JPEG.
fn photo_jpeg(path: &Path) -> Result<Vec<u8>, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut src: PathBuf = path.to_path_buf();
    let mut tmp: Option<PathBuf> = None;
    if ext == "heic" || ext == "heif" {
        let out = std::env::temp_dir().join(format!("mc3000-photo-{}.jpg", std::process::id()));
        let st = std::process::Command::new("/usr/bin/sips")
            .args(["-s", "format", "jpeg"])
            .arg(path)
            .arg("--out")
            .arg(&out)
            .output()
            .map_err(|e| format!("HEIC conversion failed: {e}"))?;
        if !st.status.success() {
            return Err("HEIC conversion failed".into());
        }
        src = out.clone();
        tmp = Some(out);
    }
    let img = image::open(&src).map_err(|e| format!("Photo could not be read: {e}"));
    if let Some(t) = tmp {
        let _ = std::fs::remove_file(t);
    }
    let img = img?;
    let img = if img.width().max(img.height()) > 1568 {
        img.resize(1568, 1568, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let mut out = Vec::new();
    img.to_rgb8()
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Jpeg)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

/// The prompt for `n` photos of one cell.
fn prompt(n: usize) -> String {
    format!("{}{PROMPT_RULES}", if n > 1 { PROMPT_MANY } else { PROMPT_ONE })
}

/// The Messages API request: one image block per photo (JPEG), then the prompt, in one message.
fn request_body(jpegs: &[Vec<u8>], model: &str) -> serde_json::Value {
    let mut content: Vec<serde_json::Value> = jpegs
        .iter()
        .map(|j| {
            let data = base64::engine::general_purpose::STANDARD.encode(j);
            serde_json::json!({"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": data}})
        })
        .collect();
    content.push(serde_json::json!({"type": "text", "text": prompt(jpegs.len())}));
    serde_json::json!({
        "model": model,
        "max_tokens": 1024,
        "messages": [{"role": "user", "content": content}]
    })
}

/// Reads the label of one cell from `paths` (photos of that cell), all in one request.
pub fn read_cell(paths: &[PathBuf], key: &str, model: &str) -> Result<CellReading, String> {
    let mut jpegs = Vec::new();
    for (k, path) in paths.iter().enumerate() {
        match photo_jpeg(path) {
            Ok(j) => jpegs.push(j),
            Err(e) if paths.len() > 1 => return Err(format!("Photo {}: {e}", k + 1)),
            Err(e) => return Err(e),
        }
    }
    if jpegs.is_empty() {
        return Err("Add a photo of the cell first".into());
    }
    let body = request_body(&jpegs, model);
    let resp = ureq::post("https://api.anthropic.com/v1/messages")
        .set("x-api-key", key)
        .set("anthropic-version", "2023-06-01")
        .set("content-type", "application/json")
        .timeout(std::time::Duration::from_secs(90))
        .send_json(body);
    let v: serde_json::Value = match resp {
        Ok(r) => r.into_json().map_err(|e| e.to_string())?,
        Err(ureq::Error::Status(code, r)) => {
            let txt = r.into_string().unwrap_or_default();
            let msg = serde_json::from_str::<serde_json::Value>(&txt)
                .ok()
                .and_then(|v| v["error"]["message"].as_str().map(str::to_owned))
                .unwrap_or(txt);
            return Err(format!("Claude returned error {code}: {msg}"));
        }
        Err(e) => return Err(format!("No connection to Claude: {e}")),
    };
    let text: String = v["content"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|c| c["text"].as_str())
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default();
    let start = text.find('{').ok_or("Claude returned no data")?;
    let end = text.rfind('}').ok_or("Claude returned no data")?;
    serde_json::from_str::<CellReading>(&text[start..=end])
        .map_err(|e| format!("Could not read Claude's answer: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_to_program_clamps() {
        let r = CellReading {
            chemistry: "NiMH".into(),
            capacity_mah: Some(2500),
            charge_current_ma: Some(3500),
            ..Default::default()
        };
        let p = r.to_program(&Program::default());
        assert_eq!(p.batt_type, 3);
        assert_eq!(p.capacity, 2500);
        assert_eq!(p.charge_current, 3000); // manual: 0.05-3.00 A
        assert_eq!(p.charge_end_v, 1650);
    }

    fn image_block(j: &[u8]) -> serde_json::Value {
        let data = base64::engine::general_purpose::STANDARD.encode(j);
        serde_json::json!({"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": data}})
    }

    #[test]
    fn one_photo_request_is_as_before() {
        // The prompt and the request of the version that took one photo.
        const OLD_PROMPT: &str = r#"This photo shows a rechargeable battery cell that will be put in a SkyRC MC3000 charger.
Read the label (brand, model, chemistry, capacity, voltage, any printed charge/discharge data).
Then suggest safe charger settings for it. Supported chemistries are exactly:
LiIon, LiFe, LiHV, NiMH, NiCd, NiZn, Eneloop, RAM, LTO.
Rules: charge current between 50 and 3000 mA and normally 0.5C unless
the label states a standard charge current; discharge current between 50 and 1000 mA, normally 0.2C;
use the label's charge cut-off and discharge cut-off voltages when printed, otherwise leave them null.
Answer with ONLY one JSON object, no other text:
{"brand_model": string, "chemistry": one of the supported names, "capacity_mah": integer or null,
 "nominal_voltage": number or null, "charge_current_ma": integer or null,
 "discharge_current_ma": integer or null, "charge_end_voltage_mv": integer or null,
 "discharge_end_voltage_mv": integer or null,
 "notes": short English sentence about what you read and anything uncertain,
 "confidence": "high" | "medium" | "low"}"#;
        let jpg = vec![0xff, 0xd8, 0xff, 1, 2, 3];
        let old = serde_json::json!({
            "model": "m",
            "max_tokens": 1024,
            "messages": [{
                "role": "user",
                "content": [image_block(&jpg), {"type": "text", "text": OLD_PROMPT}]
            }]
        });
        assert_eq!(request_body(&[jpg], "m"), old);
    }

    #[test]
    fn three_photos_go_in_one_message() {
        let jpegs = vec![vec![1u8, 1], vec![2u8, 2], vec![3u8, 3]];
        let body = request_body(&jpegs, "m");
        let msgs = body["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 1);
        let content = msgs[0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 4);
        for (k, j) in jpegs.iter().enumerate() {
            assert_eq!(content[k], image_block(j)); // in the order given
        }
        assert_eq!(content[3]["type"], "text");
        let text = content[3]["text"].as_str().unwrap();
        assert!(text.contains("same rechargeable battery cell"));
        assert!(text.contains("from all photos together"));
        assert!(text.contains("different cells") && text.contains("\"low\""));
        assert!(text.ends_with(PROMPT_RULES)); // the same answer format
    }
}
