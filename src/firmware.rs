//! Firmware check: compare the charger's firmware version with the newest one SkyRC
//! publishes on its MC3000 product page. Updating itself is done with SkyRC's own
//! "MC3000 Firmware Update" tool over USB; this app never writes firmware.

/// SkyRC's MC3000 page, which links the firmware update tools.
pub const PAGE: &str = "https://www.skyrc.com/MC3000_Charger";
/// The newest version seen on that page on 2026-12-07 (used when the page can't be read).
pub const KNOWN_LATEST: &str = "1.27";
pub const KNOWN_MAC_URL: &str = "https://www.skyrc.com/files/203/MC3000_Firmware_Update_V1.27_macOS.zip";
pub const KNOWN_WIN_URL: &str = "https://www.skyrc.com/files/93/MC3000_Firmware_Update__V1.27.zip";
/// The Android app asks for an update before it shows the settings below this version.
pub const MIN_FOR_SETTINGS: &str = "1.14";

#[derive(Clone, Debug)]
pub struct Latest {
    pub version: String,
    pub mac_url: String,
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

/// Open a web address in the default browser.
pub fn open_url(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("/usr/bin/open").arg(url).spawn();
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
