//! Firmware update over USB, the way SkyRC's own macOS tool "MC3K" does it: the charger is
//! restarted in update mode, then the image goes over in 1 KB pages of 31-byte packets.
//! Pure logic: the USB side is a `Link` (see usb.rs), so the sequence is tested with a fake.
//!
//! Answers seen on a real charger (hardware 2.2; 64 bytes, the first 32 count):
//! cmd 0 → `00 0E 55 55 55 00…`; cmd 1 → the whole packet echoed (`01`, length, sum);
//! cmd 2 → `02`, address, `04 00`, then `01` (page accepted); cmd 4 → `04 01` (image accepted).
//! cmd 3 gets no answer; on cmd 5 none is waited for. A page takes about 1.6 s.

use std::time::Duration;

/// Size of one flash page; the image is padded to whole pages.
pub const PAGE: usize = 1024;
/// The largest (padded) image the tool accepts.
pub const MAX_LEN: usize = 0x1C000;
/// Data bytes in one cmd-3 packet.
const CHUNK: usize = 31;
/// cmd-3 packets per page: 33 × 31 bytes, then one with the last byte.
pub const CHUNKS_PER_PAGE: usize = 34;
/// How long to wait for each answer of the charger (well above what a page takes).
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// Normal-mode command that restarts the charger in update mode.
const CMD_ENTER_UPDATE: u8 = 0x88;

/// A firmware image ready to send: padded to whole pages, with its checksum.
pub struct Image {
    data: Vec<u8>,
    checksum: u32,
}

impl Image {
    /// Refuses an empty or too large file, and one that does not start with a plausible
    /// vector table for this charger (stack pointer in RAM, reset handler in the app area).
    pub fn new(bytes: &[u8]) -> Result<Image, String> {
        if bytes.is_empty() {
            return Err("The firmware file is empty".into());
        }
        let padded = bytes.len().div_ceil(PAGE) * PAGE;
        if padded > MAX_LEN {
            return Err(format!("The firmware file is too large ({} bytes, at most {MAX_LEN})", bytes.len()));
        }
        let word = |i: usize| bytes.get(i..i + 4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
        let (Some(sp), Some(reset)) = (word(0), word(4)) else {
            return Err("The firmware file is too short".into());
        };
        if !(0x2000_0000..0x2002_0000).contains(&sp) || !(0x0800_4000..0x0802_0000).contains(&reset) {
            return Err(format!("This is not MC3000 firmware (stack {sp:08X}, reset {reset:08X})"));
        }
        let mut data = bytes.to_vec();
        data.resize(padded, 0);
        let checksum = data.iter().fold(0u32, |s, &b| s.wrapping_add(b as u32));
        Ok(Image { data, checksum })
    }

    pub fn page_count(&self) -> usize {
        self.data.len() / PAGE
    }

    #[cfg(test)]
    pub fn padded(&self) -> &[u8] {
        &self.data
    }
}

/// The USB connection to the charger in update mode. `write` gets the 32 bytes of a packet
/// (the report id is added by the link); `read` gives None when nothing came within `timeout`.
pub trait Link {
    fn write(&mut self, data: &[u8]) -> Result<(), String>;
    fn read(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, String>;
}

/// The 64-byte report (normal mode) that restarts the charger in update mode: the same
/// framing as the other USB commands (`0F 03 88 00 88 FF FF`).
pub fn enter_update() -> [u8; 64] {
    let mut b = [0u8; 64];
    b[..7].copy_from_slice(&[0x0F, 0x03, CMD_ENTER_UPDATE, 0x00, CMD_ENTER_UPDATE, 0xFF, 0xFF]);
    b
}

fn packet(cmd: u8) -> [u8; 32] {
    let mut b = [0u8; 32];
    b[0] = cmd;
    b
}

/// cmd 0: hello.
pub fn hello() -> [u8; 32] {
    packet(0)
}

/// cmd 1: padded length and checksum (both big-endian).
pub fn header(image: &Image) -> [u8; 32] {
    let mut b = packet(1);
    b[1..5].copy_from_slice(&(image.data.len() as u32).to_be_bytes());
    b[5..9].copy_from_slice(&image.checksum.to_be_bytes());
    b
}

/// cmd 2: start of a page (address and page size, big-endian).
pub fn page(index: usize) -> [u8; 32] {
    let mut b = packet(2);
    b[1..5].copy_from_slice(&((index * PAGE) as u32).to_be_bytes());
    b[5..7].copy_from_slice(&(PAGE as u16).to_be_bytes());
    b
}

/// cmd 3: packet `n` (0..34) of page `index`.
pub fn chunk(image: &Image, index: usize, n: usize) -> [u8; 32] {
    let mut b = packet(3);
    let start = index * PAGE + n * CHUNK;
    let end = (start + CHUNK).min((index + 1) * PAGE);
    b[1..1 + end - start].copy_from_slice(&image.data[start..end]);
    b
}

/// cmd 4: all pages sent.
pub fn finish() -> [u8; 32] {
    packet(4)
}

/// cmd 5: leave update mode (the charger restarts).
pub fn leave() -> [u8; 32] {
    packet(5)
}

/// Sends `image` to a charger that is already in update mode. `pause` goes after every cmd-3
/// packet (30 ms in the app, as the tool). `progress` gets 0..1 and a line for the user.
/// Every answer is checked (see the module comment); a wrong one stops the update before
/// cmd 5, so the charger stays in update mode and can be tried again.
pub fn run(link: &mut dyn Link, image: &Image, pause: Duration, progress: &mut dyn FnMut(f32, &str)) -> Result<(), String> {
    let pages = image.page_count();
    progress(0.0, "Contacting the charger's update mode…");
    ask(link, &hello(), "hello")?;
    let size = header(image);
    let r = ask(link, &size, "firmware size")?;
    if (1..9).any(|i| byte(&r, i) != size[i]) {
        return Err(unexpected("firmware size", &r));
    }
    for p in 0..pages {
        progress(p as f32 / pages as f32, &format!("Writing page {} of {pages}…", p + 1));
        let start = page(p);
        let r = ask(link, &start, &format!("page {}", p + 1))?;
        if (1..7).any(|i| byte(&r, i) != start[i]) || byte(&r, 7) != 1 {
            return Err(format!("The charger refused page {}", p + 1));
        }
        for n in 0..CHUNKS_PER_PAGE {
            link.write(&chunk(image, p, n)).map_err(write_failed)?;
            if !pause.is_zero() {
                std::thread::sleep(pause);
            }
        }
    }
    progress(1.0, "Finishing…");
    let r = ask(link, &finish(), "finish")?;
    if byte(&r, 1) != 1 {
        return Err("The charger did not accept the firmware (checksum)".into());
    }
    // The charger restarts; no answer is waited for.
    link.write(&leave()).map_err(write_failed)?;
    Ok(())
}

fn write_failed(e: String) -> String {
    format!("Writing to the charger failed: {e}")
}

/// Byte `i` of an answer (0 past its end).
fn byte(r: &[u8], i: usize) -> u8 {
    r.get(i).copied().unwrap_or(0)
}

fn unexpected(what: &str, r: &[u8]) -> String {
    let hex: Vec<String> = (0..9).map(|i| format!("{:02X}", byte(r, i))).collect();
    format!("The charger gave an unexpected answer ({what}: {})", hex.join(" "))
}

/// Sends a packet and waits for the charger's answer, which starts with the same command.
fn ask(link: &mut dyn Link, pkt: &[u8; 32], what: &str) -> Result<Vec<u8>, String> {
    link.write(pkt).map_err(write_failed)?;
    match link.read(REPLY_TIMEOUT).map_err(|e| format!("Reading from the charger failed: {e}"))? {
        Some(r) if byte(&r, 0) == pkt[0] && !r.is_empty() => Ok(r),
        Some(r) => Err(unexpected(what, &r)),
        None => Err(format!("The charger did not answer ({what})")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// A bootloader that answers as the real charger did (see the module comment), keeps the
    /// pages it gets, checks every packet and accepts the image only when length and sum match.
    #[derive(Default)]
    struct Fake {
        sent: Vec<Vec<u8>>,
        replies: VecDeque<Vec<u8>>,
        flash: Vec<u8>,
        addr: usize,
        filled: usize,
        header: Option<(u32, u32)>,
        timeouts: usize,
        /// Do not answer this command.
        silent_on: Option<u8>,
        /// Changes the answer to a command (gets the command and the address of a cmd 2).
        tamper: Option<Box<dyn FnMut(u8, usize, &mut Vec<u8>)>>,
    }

    impl Link for Fake {
        fn write(&mut self, d: &[u8]) -> Result<(), String> {
            assert_eq!(d.len(), 32, "update-mode packets are 32 bytes");
            self.sent.push(d.to_vec());
            let be = |r: std::ops::Range<usize>| d[r].iter().fold(0u32, |v, &b| (v << 8) | b as u32);
            let mut r = vec![0u8; 64];
            let answer = match d[0] {
                0 => {
                    r[..5].copy_from_slice(&[0x00, 0x0E, 0x55, 0x55, 0x55]);
                    true
                }
                1 => {
                    self.header = Some((be(1..5), be(5..9)));
                    r[..32].copy_from_slice(d);
                    true
                }
                2 => {
                    self.addr = be(1..5) as usize;
                    assert_eq!(be(5..7), 1024, "page size");
                    self.filled = 0;
                    self.flash.resize(self.flash.len().max(self.addr + PAGE), 0);
                    r[..7].copy_from_slice(&d[..7]);
                    r[7] = 1;
                    true
                }
                3 => {
                    let n = (PAGE - self.filled).min(CHUNK);
                    assert!(n > 0, "more than 34 packets for one page");
                    self.flash[self.addr + self.filled..self.addr + self.filled + n].copy_from_slice(&d[1..1 + n]);
                    assert!(d[1 + n..].iter().all(|&b| b == 0), "padding of a short packet");
                    self.filled += n;
                    false
                }
                4 => {
                    assert_eq!(self.filled, PAGE, "last page incomplete");
                    let sum = self.flash.iter().fold(0u32, |s, &b| s.wrapping_add(b as u32));
                    r[0] = 4;
                    r[1] = (self.header == Some((self.flash.len() as u32, sum))) as u8;
                    true
                }
                5 => false,
                c => panic!("unknown command {c}"),
            };
            if answer && self.silent_on != Some(d[0]) {
                if let Some(t) = self.tamper.as_mut() {
                    t(d[0], self.addr, &mut r);
                }
                self.replies.push_back(r);
            }
            Ok(())
        }

        fn read(&mut self, _timeout: Duration) -> Result<Option<Vec<u8>>, String> {
            match self.replies.pop_front() {
                Some(r) => Ok(Some(r)),
                None => {
                    self.timeouts += 1;
                    Ok(None)
                }
            }
        }
    }

    /// A plausible image of `len` bytes with varied content.
    fn image_bytes(len: usize) -> Vec<u8> {
        let mut b: Vec<u8> = (0..len).map(|i| (i * 7 + i / 255) as u8).collect();
        b[..8].copy_from_slice(&[0xF8, 0x36, 0x00, 0x20, 0x01, 0x41, 0x00, 0x08]);
        b
    }

    #[test]
    fn packets_are_byte_exact() {
        let mut e = [0u8; 64];
        e[..7].copy_from_slice(&[0x0F, 0x03, 0x88, 0x00, 0x88, 0xFF, 0xFF]);
        assert_eq!(enter_update(), e);
        // Same framing as the app's other USB commands.
        assert_eq!(&enter_update()[..], &crate::protocol::start_stop(0x88)[1..]);

        assert_eq!(hello(), [0u8; 32]);
        let mut f = [0u8; 32];
        f[0] = 4;
        assert_eq!(finish(), f);
        f[0] = 5;
        assert_eq!(leave(), f);

        // 8 bytes: one page; sum F8+36+20+01+41+08 = 0x198.
        let img = Image::new(&[0xF8, 0x36, 0x00, 0x20, 0x01, 0x41, 0x00, 0x08]).unwrap();
        assert_eq!(img.page_count(), 1);
        assert_eq!(header(&img)[..10], [0x01, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x01, 0x98, 0x00]);
        assert!(header(&img)[9..].iter().all(|&b| b == 0));

        assert_eq!(page(0)[..8], [0x02, 0, 0, 0, 0, 0x04, 0x00, 0]);
        assert_eq!(page(2)[..8], [0x02, 0x00, 0x00, 0x08, 0x00, 0x04, 0x00, 0]);
        assert_eq!(page(111)[..7], [0x02, 0x00, 0x01, 0xBC, 0x00, 0x04, 0x00]);

        let mut bytes = image_bytes(3000);
        bytes[1024 + 1023] = 0xAB;
        let img = Image::new(&bytes).unwrap();
        let c = chunk(&img, 0, 0);
        assert_eq!(c[0], 3);
        assert_eq!(&c[1..], &bytes[0..31]);
        assert_eq!(&chunk(&img, 1, 32)[1..], &bytes[1024 + 992..1024 + 1023]);
        // The 34th packet: the page's last byte, then 30 zero bytes.
        let mut last = [0u8; 32];
        last[0] = 3;
        last[1] = 0xAB;
        assert_eq!(chunk(&img, 1, 33), last);
        // Past the file's end the padding is zero.
        assert!(chunk(&img, 2, 33)[1..].iter().all(|&b| b == 0));
    }

    #[test]
    fn images_are_checked() {
        assert!(Image::new(&[]).is_err());
        assert!(Image::new(&[0xF8, 0x36, 0x00, 0x20]).is_err());
        assert!(Image::new(&image_bytes(MAX_LEN)).is_ok());
        assert!(Image::new(&image_bytes(MAX_LEN + 1)).is_err());
        let mut b = image_bytes(2000);
        b[3] = 0x00; // stack pointer 0x000036F8: not in RAM
        assert!(Image::new(&b).is_err());
        let mut b = image_bytes(2000);
        b[5] = 0x00; // reset 0x08000001: the bootloader's area
        assert!(Image::new(&b).is_err());
        let img = Image::new(&image_bytes(2500)).unwrap();
        assert_eq!(img.padded().len(), 3072);
        assert_eq!(img.page_count(), 3);
        assert_eq!(img.checksum, image_bytes(2500).iter().map(|&b| b as u32).sum::<u32>());
    }

    #[test]
    fn whole_update_against_a_fake_bootloader() {
        let bytes = image_bytes(2500);
        let img = Image::new(&bytes).unwrap();
        let mut fake = Fake::default();
        let mut steps = Vec::new();
        run(&mut fake, &img, Duration::ZERO, &mut |f, t| steps.push((f, t.to_string()))).unwrap();

        assert_eq!(fake.timeouts, 0, "a reply timeout was hit");
        assert_eq!(fake.flash, img.padded(), "the pages put together are not the image");
        let sum: u32 = fake.flash.iter().map(|&b| b as u32).sum();
        assert_eq!(fake.header, Some((3072, sum)));
        assert_eq!(&fake.flash[..2500], &bytes[..]);

        let mut order = vec![0u8, 1];
        for _ in 0..3 {
            order.push(2);
            order.extend([3; CHUNKS_PER_PAGE]);
        }
        order.extend([4, 5]);
        assert_eq!(fake.sent.iter().map(|p| p[0]).collect::<Vec<_>>(), order);
        assert_eq!(fake.sent.iter().filter(|p| p[0] == 2).map(|p| p[3]).collect::<Vec<_>>(), [0x00, 0x04, 0x08]);

        assert!(steps.windows(2).all(|w| w[0].0 <= w[1].0), "progress goes back");
        assert_eq!(steps.last().unwrap().0, 1.0);
        assert!(steps.iter().any(|(_, t)| t == "Writing page 3 of 3…"));
    }

    #[test]
    fn a_missing_reply_stops_the_update() {
        let img = Image::new(&image_bytes(2500)).unwrap();
        for silent in [0u8, 1, 2, 4] {
            let mut fake = Fake { silent_on: Some(silent), ..Default::default() };
            let r = run(&mut fake, &img, Duration::ZERO, &mut |_, _| {});
            assert!(r.unwrap_err().contains("did not answer"));
            assert_eq!(fake.sent.last().unwrap()[0], silent, "went on after a missing reply to cmd {silent}");
            assert!(!fake.sent.iter().any(|p| p[0] == 5), "left update mode after a failure");
        }
    }

    /// An update of 3 pages against a fake whose answers `tamper` changes: it must fail, and
    /// must not send cmd 5 (the charger stays in update mode for another try).
    fn refused(tamper: impl FnMut(u8, usize, &mut Vec<u8>) + 'static) -> (String, Fake) {
        let img = Image::new(&image_bytes(2500)).unwrap();
        let mut fake = Fake { tamper: Some(Box::new(tamper)), ..Default::default() };
        let e = run(&mut fake, &img, Duration::ZERO, &mut |_, _| {}).unwrap_err();
        assert!(!fake.sent.iter().any(|p| p[0] == 5), "left update mode after: {e}");
        (e, fake)
    }

    #[test]
    fn an_answer_to_another_command_stops_the_update() {
        for cmd in [0u8, 1, 2, 4] {
            let (e, fake) = refused(move |c, _, r| {
                if c == cmd {
                    r[0] = 0xEE
                }
            });
            assert!(e.starts_with("The charger gave an unexpected answer"), "{e}");
            assert_eq!(fake.sent.last().unwrap()[0], cmd, "went on after a wrong answer to cmd {cmd}");
        }
        let (e, _) = refused(|c, _, r| {
            if c == 0 {
                r[0] = 0xEE
            }
        });
        assert_eq!(e, "The charger gave an unexpected answer (hello: EE 0E 55 55 55 00 00 00 00)");
    }

    #[test]
    fn a_wrong_size_echo_stops_the_update() {
        let (e, fake) = refused(|c, _, r| {
            if c == 1 {
                r[8] ^= 1
            }
        });
        assert!(e.starts_with("The charger gave an unexpected answer (firmware size: 01 00 00 0C 00 "), "{e}");
        assert_eq!(fake.sent.last().unwrap()[0], 1);
    }

    #[test]
    fn a_refused_page_stops_the_update() {
        // Page 2 not accepted (byte 7 is not 1): no data for it.
        let (e, fake) = refused(|c, addr, r| {
            if c == 2 && addr == 1024 {
                r[7] = 0
            }
        });
        assert_eq!(e, "The charger refused page 2");
        assert_eq!(fake.sent.last().unwrap()[0], 2, "data sent after a refused page");
        // The answer names another address, or another page size.
        let (e, _) = refused(|c, addr, r| {
            if c == 2 && addr == 2048 {
                r[3] = 0x04
            }
        });
        assert_eq!(e, "The charger refused page 3");
        let (e, _) = refused(|c, _, r| {
            if c == 2 {
                r[6] = 0x01
            }
        });
        assert_eq!(e, "The charger refused page 1");
    }

    #[test]
    fn a_refused_checksum_stops_before_the_restart() {
        let (e, fake) = refused(|c, _, r| {
            if c == 4 {
                r[1] = 0
            }
        });
        assert_eq!(e, "The charger did not accept the firmware (checksum)");
        assert_eq!(fake.sent.last().unwrap()[0], 4);

        // A data byte that changes on the way: the fake's own sum check refuses the image.
        struct Noisy(Fake);
        impl Link for Noisy {
            fn write(&mut self, d: &[u8]) -> Result<(), String> {
                let mut d = d.to_vec();
                if d[0] == 3 && self.0.sent.iter().filter(|p| p[0] == 3).count() == 40 {
                    d[5] ^= 0x10;
                }
                self.0.write(&d)
            }
            fn read(&mut self, t: Duration) -> Result<Option<Vec<u8>>, String> {
                self.0.read(t)
            }
        }
        let img = Image::new(&image_bytes(2500)).unwrap();
        let mut noisy = Noisy(Fake::default());
        let e = run(&mut noisy, &img, Duration::ZERO, &mut |_, _| {}).unwrap_err();
        assert_eq!(e, "The charger did not accept the firmware (checksum)");
        assert!(!noisy.0.sent.iter().any(|p| p[0] == 5));
    }
}
