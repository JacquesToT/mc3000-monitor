//! Firmware check: compare the charger's firmware version with the newest one SkyRC
//! publishes on its MC3000 product page, and get the firmware file for an update over USB
//! (see flash.rs) out of SkyRC's own macOS update tool. SkyRC's tool remains the fallback.

use std::io::Read;

/// SkyRC's MC3000 page, which links the firmware update tools.
pub const PAGE: &str = "https://www.skyrc.com/MC3000_Charger";
/// The newest version seen on that page on 2026-12-07 (used when the page can't be read).
pub const KNOWN_LATEST: &str = "1.27";
pub const KNOWN_MAC_URL: &str = "https://www.skyrc.com/files/203/MC3000_Firmware_Update_V1.27_macOS.zip";
pub const KNOWN_WIN_URL: &str = "https://www.skyrc.com/files/93/MC3000_Firmware_Update__V1.27.zip";
/// The Android app asks for an update before it shows the settings below this version.
#[cfg_attr(feature = "appstore", allow(dead_code))]
pub const MIN_FOR_SETTINGS: &str = "1.14";

#[derive(Clone, Debug)]
#[cfg_attr(feature = "appstore", allow(dead_code))]
pub struct Latest {
    pub version: String,
    pub mac_url: String,
    /// Read from the page; the app no longer links to it.
    #[allow(dead_code)]
    pub win_url: String,
    /// false when the page could not be read and the known values are used.
    pub online: bool,
}

impl Latest {
    pub fn known() -> Self {
        Latest { version: KNOWN_LATEST.into(), mac_url: KNOWN_MAC_URL.into(), win_url: KNOWN_WIN_URL.into(), online: false }
    }
}

/// A version like "1.27" as hundredths (127), for comparing.
pub fn hundredths(v: &str) -> Option<u32> {
    let v = v.trim().trim_start_matches(['V', 'v']);
    let (a, b) = v.split_once('.').unwrap_or((v, "0"));
    let b = if b.len() == 1 { format!("{b}0") } else { b.chars().take(2).collect() };
    Some(a.parse::<u32>().ok()? * 100 + b.parse::<u32>().ok()?)
}

/// The newest update tools linked on the page: (version, macOS link, Windows link).
#[cfg_attr(feature = "appstore", allow(dead_code))]
pub fn parse_page(html: &str) -> Option<Latest> {
    let mut best: Option<(u32, String, String, String)> = None; // (v, text, mac, win)
    for part in html.split("href=\"").skip(1) {
        let Some(url) = part.split('"').next() else { continue };
        let Some(pos) = url.find("MC3000_Firmware_Update") else { continue };
        let tail = &url[pos..];
        let Some(vpos) = tail.find("_V") else { continue };
        let ver: String = tail[vpos + 2..].chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        let ver = ver.trim_end_matches('.').to_string();
        let Some(h) = hundredths(&ver) else { continue };
        let url = if url.starts_with("http") { url.to_string() } else { format!("https://www.skyrc.com{url}") };
        let mac = url.contains("macOS");
        let e = best.get_or_insert((h, ver.clone(), String::new(), String::new()));
        if h > e.0 {
            *e = (h, ver.clone(), String::new(), String::new());
        }
        if h == e.0 {
            if mac {
                e.2 = url;
            } else {
                e.3 = url;
            }
        }
    }
    let (_, version, mac, win) = best?;
    Some(Latest { version, mac_url: if mac.is_empty() { PAGE.into() } else { mac }, win_url: if win.is_empty() { PAGE.into() } else { win }, online: true })
}

/// Read SkyRC's page (sends nothing but a plain page request).
#[cfg_attr(feature = "appstore", allow(dead_code))]
pub fn fetch_latest() -> Result<Latest, String> {
    let html = ureq::get(PAGE)
        .set("User-Agent", "Mozilla/5.0 (Macintosh) MC3000-Monitor")
        .timeout(std::time::Duration::from_secs(20))
        .call()
        .map_err(|e| format!("Could not reach skyrc.com: {e}"))?
        .into_string()
        .map_err(|e| e.to_string())?;
    parse_page(&html).ok_or_else(|| "No firmware link found on SkyRC's page".into())
}

/// Firmware files checked for this app: SHA-256 of `mc3kApp_<version>.bin` in SkyRC's macOS
/// update tool (both are in the same zip). Other versions are left to SkyRC's own tool.
const VERIFIED: &[(&str, &str)] = &[
    ("1.27", "df65fc92eaa0042bfc1a86bd531738a086e917246877ba9d65bf27aa3de2f6cb"),
    ("1.25", "a30ec8cfbfcc8b0a537405a718202e7b89dc03d86fc690d05916e475bfb8a2c2"),
];
/// SkyRC's zip is about 1 MB; anything much larger is not it.
const MAX_DOWNLOAD: u64 = 20 * 1024 * 1024;

/// Whether this app can install `version` itself.
pub fn verified(version: &str) -> bool {
    VERIFIED.iter().any(|(v, _)| *v == version)
}

/// The versions this app can install, newest first.
pub fn verified_versions() -> Vec<&'static str> {
    let mut v: Vec<&str> = VERIFIED.iter().map(|(v, _)| *v).collect();
    v.sort_by_key(|v| std::cmp::Reverse(hundredths(v)));
    v
}

fn not_verified(version: &str) -> String {
    format!("V{version} is not verified for this app yet – use SkyRC's tool")
}

/// Download SkyRC's macOS update tool (`latest.mac_url`) and take firmware `version` out of
/// it, checked against `VERIFIED`. Sends nothing to the charger.
pub fn download_image(latest: &Latest, version: &str) -> Result<Vec<u8>, String> {
    if !verified(version) {
        return Err(not_verified(version));
    }
    if !latest.mac_url.starts_with("https://www.skyrc.com/") {
        return Err(format!("Unexpected download address: {}", latest.mac_url));
    }
    let resp = ureq::get(&latest.mac_url)
        .set("User-Agent", "Mozilla/5.0 (Macintosh) MC3000-Monitor")
        .timeout(std::time::Duration::from_secs(120))
        .call()
        .map_err(|e| format!("Could not download the firmware from skyrc.com: {e}"))?;
    let mut zip = Vec::new();
    resp.into_reader()
        .take(MAX_DOWNLOAD + 1)
        .read_to_end(&mut zip)
        .map_err(|e| format!("Could not download the firmware from skyrc.com: {e}"))?;
    if zip.len() as u64 > MAX_DOWNLOAD {
        return Err("The download from skyrc.com is much larger than expected".into());
    }
    image_from_zip(&zip, version, VERIFIED)
}

/// `mc3kApp_<version>.bin` from the zip, only when its SHA-256 is the one listed in `verified`.
fn image_from_zip(zip_bytes: &[u8], version: &str, verified: &[(&str, &str)]) -> Result<Vec<u8>, String> {
    let want = verified.iter().find(|(v, _)| *v == version).map(|(_, h)| *h).ok_or_else(|| not_verified(version))?;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes)).map_err(|e| format!("The download is not a valid zip file: {e}"))?;
    let file = format!("mc3kApp_{version}.bin");
    // The file name itself, so a macOS "._" companion file is not taken.
    let name = zip
        .file_names()
        .filter_map(Result::ok)
        .find(|n| n.as_ref() == file || n.ends_with(&format!("/{file}")))
        .map(|n| n.into_owned())
        .ok_or_else(|| format!("{file} was not found in SkyRC's download"))?;
    let mut bytes = Vec::new();
    zip.by_name(&name)
        .map_err(|e| format!("{file} could not be read: {e}"))?
        .take(crate::flash::MAX_LEN as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{file} could not be read: {e}"))?;
    if bytes.len() > crate::flash::MAX_LEN {
        return Err(format!("{file} is larger than the charger's firmware can be"));
    }
    use sha2::Digest;
    let hash = format!("{:x}", sha2::Sha256::digest(&bytes));
    if hash != want {
        return Err(format!("{file} from skyrc.com is not the verified file – nothing was sent to the charger"));
    }
    Ok(bytes)
}

/// Open a web address in the default browser.
pub fn open_url(url: &str) {
    // LaunchServices (NSWorkspace) instead of /usr/bin/open: works inside the App Sandbox.
    #[cfg(target_os = "macos")]
    let _ = webbrowser::open(url);
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("cmd").args(["/C", "start", "", url]).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare() {
        assert_eq!(hundredths("1.27"), Some(127));
        assert_eq!(hundredths("V1.14"), Some(114));
        assert_eq!(hundredths("1.1"), Some(110));
        assert!(hundredths("1.13").unwrap() < hundredths(MIN_FOR_SETTINGS).unwrap() + 1);
    }

    /// Live check against skyrc.com (run with --ignored).
    #[test]
    #[ignore]
    fn live_page() {
        let l = fetch_latest().unwrap();
        println!("live: V{} mac={} win={}", l.version, l.mac_url, l.win_url);
        assert!(hundredths(&l.version).unwrap() >= 127);
    }

    fn zip_with(files: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in files {
            w.start_file(*name, opts).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    #[test]
    fn firmware_file_comes_from_the_zip_only_when_verified() {
        use sha2::Digest;
        let bin: Vec<u8> = (0..5000u32).map(|i| (i * 13 + i / 7) as u8).collect();
        let hash = format!("{:x}", sha2::Sha256::digest(&bin));
        let list = [("1.27", hash.as_str())];
        let zip = zip_with(&[
            ("__MACOSX/MC3K/MC3K.app/Contents/Resources/._mc3kApp_1.27.bin", b"mac junk"),
            ("MC3K/MC3K.app/Contents/Resources/mc3kApp_1.25.bin", b"older"),
            ("MC3K/MC3K.app/Contents/Resources/mc3kApp_1.27.bin", &bin),
        ]);
        assert_eq!(image_from_zip(&zip, "1.27", &list).unwrap(), bin);
        let wrong = "0".repeat(64);
        assert!(image_from_zip(&zip, "1.27", &[("1.27", wrong.as_str())]).unwrap_err().contains("not the verified file"));
        assert!(image_from_zip(&zip, "1.28", &list).unwrap_err().contains("not verified"));
        assert!(image_from_zip(&zip, "1.28", &[("1.28", hash.as_str())]).unwrap_err().contains("not found"));
        assert!(image_from_zip(b"no zip", "1.27", &list).is_err());
        let big = zip_with(&[("mc3kApp_1.27.bin", &vec![0u8; crate::flash::MAX_LEN + 1])]);
        assert!(image_from_zip(&big, "1.27", &list).unwrap_err().contains("larger"));
        assert!(verified("1.27") && verified("1.25") && !verified("1.28"));
        assert_eq!(verified_versions(), ["1.27", "1.25"]);
    }

    /// Live: download SkyRC's tool and check every verified file (run with --ignored; nothing goes to a charger).
    #[test]
    #[ignore]
    fn live_download() {
        for v in verified_versions() {
            let img = download_image(&Latest::known(), v).unwrap();
            let img = crate::flash::Image::new(&img).unwrap();
            println!("live: V{v} {} pages", img.page_count());
        }
    }

    #[test]
    fn page_links_are_found() {
        let html = r#"<a href="https://www.skyrc.com/files/23/Cheat_Sheet_Firmware_V1.13.pdf">x</a>
            <a href="https://www.skyrc.com/files/203/MC3000_Firmware_Update_V1.27_macOS.zip">mac</a>
            <a href="https://www.skyrc.com/files/90/MC3000_Firmware_Update__V1.18.zip">old</a>
            <a href="https://www.skyrc.com/files/93/MC3000_Firmware_Update__V1.27.zip">win</a>"#;
        let l = parse_page(html).unwrap();
        assert_eq!(l.version, "1.27");
        assert!(l.mac_url.ends_with("V1.27_macOS.zip"));
        assert!(l.win_url.ends_with("__V1.27.zip"));
    }
}
