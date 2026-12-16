//! Background worker that owns the connection to the charger (USB, or Bluetooth to watch).

use crate::ble;
use crate::flash;
use crate::protocol::{self, ChargerSettings, Program, Reply, Status};
use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

pub enum Cmd {
    ReadProgram(u8),
    WriteProgram(u8, Program),
    /// Start the slots in the mask (USB always starts all, as the original).
    Start(u8),
    Stop(u8),
    #[allow(dead_code)]
    Poll(bool),
    Bluetooth(bool),
    /// Let go of the charger (USB and Bluetooth) and stay away until `Pause(false)`: SkyRC's
    /// firmware tool can only open the charger when nobody else has it.
    Pause(bool),
    /// Charger settings and version (Bluetooth only, as the Android app).
    ReadSettings,
    WriteSettings(ChargerSettings),
    FactoryReset,
    CalibrationReset,
    /// Firmware/hardware version (USB 0x5A, Bluetooth 0x57).
    ReadVersion,
    /// Write this firmware image over USB (see flash.rs). `enter`: the charger is in normal
    /// mode and is first restarted in update mode; otherwise it is used as it is (a retry).
    Flash { image: Vec<u8>, enter: bool },
}

#[derive(Clone, PartialEq)]
pub enum LinkKind {
    Usb,
    Ble(String),
}

pub enum Ev {
    Connected(Option<LinkKind>),
    Program { slot: u8, busy: bool, program: Program },
    Status(Status),
    WriteAck,
    Settings(ChargerSettings),
    Version { firmware: String, hardware: String },
    /// Answer to a settings write or a reset: (what, accepted).
    Done(&'static str, bool),
    Log(String),
    Flash(FlashEv),
}

pub enum FlashEv {
    /// 0..1 and the step for the user.
    Progress(f32, String),
    Done,
    Failed(String),
}

const POLL: Duration = Duration::from_millis(250);
/// No answer from the charger over Bluetooth for this long = connection lost.
const BT_SILENCE: Duration = Duration::from_secs(5);

pub fn spawn(rx: Receiver<Cmd>, tx: Sender<Ev>, ctx: eframe::egui::Context) {
    std::thread::spawn(move || run(rx, tx, ctx));
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ")
}

fn run(rx: Receiver<Cmd>, tx: Sender<Ev>, ctx: eframe::egui::Context) {
    let send = |e: Ev| {
        let _ = tx.send(e);
        ctx.request_repaint();
    };
    let mut api = match hidapi::HidApi::new() {
        Ok(a) => Some(a),
        Err(e) => {
            send(Ev::Log(format!("USB not available: {e}")));
            None
        }
    };
    let mut dev: Option<hidapi::HidDevice> = None;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .ok();
    let mut bt: Option<ble::Ble> = None;
    let mut bt_on = false;
    let mut paused = false;
    let mut bt_slot: u8 = 0;
    let mut bt_last_try = Instant::now() - Duration::from_secs(60);
    let mut bt_raw_logged = 0;
    // When the charger last answered over Bluetooth: it answers every status request, so a
    // long silence means it is switched off or out of range (macOS does not always report that).
    let mut bt_last_rx = Instant::now();
    // Bluetooth packets waiting to go out, each with the pause after it (as the Android app).
    let mut bt_queue: VecDeque<([u8; 20], u64)> = VecDeque::new();
    let mut bt_next = Instant::now();
    let mut queue: VecDeque<[u8; 65]> = VecDeque::new();
    let mut bad_status = 0u32;
    let mut poll_slot: u8 = 0;
    let mut last_send = Instant::now() - POLL;
    let mut last_try = Instant::now() - Duration::from_secs(5);

    loop {
        // Commands from the window.
        loop {
            match rx.try_recv() {
                Ok(Cmd::Bluetooth(on)) => {
                    bt_on = on;
                    if !on {
                        if let (Some(b), Some(rt)) = (bt.take(), rt.as_ref()) {
                            b.disconnect(rt);
                            send(Ev::Connected(None));
                        }
                    } else {
                        bt_last_try = Instant::now() - Duration::from_secs(60);
                    }
                }
                Ok(Cmd::Pause(on)) => {
                    paused = on;
                    if on {
                        if let (Some(b), Some(rt)) = (bt.take(), rt.as_ref()) {
                            b.disconnect(rt);
                        }
                        dev = None;
                        queue.clear();
                        bt_queue.clear();
                        send(Ev::Connected(None));
                        send(Ev::Log("Charger released for the firmware update".into()));
                    } else {
                        last_try = Instant::now() - Duration::from_secs(5);
                        bt_last_try = Instant::now() - Duration::from_secs(60);
                    }
                }
                // Runs the whole update here, so nothing else is sent to the charger meanwhile.
                Ok(Cmd::Flash { image, enter }) => {
                    queue.clear();
                    bt_queue.clear();
                    if dev.is_some() {
                        send(Ev::Connected(None));
                    }
                    let r = if bt.is_some() { Err(NO_USB.to_string()) } else { flash_usb(api.as_mut(), &mut dev, &image, enter, &send) };
                    dev = None;
                    match r {
                        Ok(()) => {
                            send(Ev::Log("Firmware update done – waiting for the charger to restart".into()));
                            send(Ev::Flash(FlashEv::Done));
                            std::thread::sleep(Duration::from_secs(2));
                            // Look for it over USB straight away (the app then reads the version
                            // again on connect); Bluetooth only when it does not come back.
                            paused = false;
                            last_try = Instant::now() - Duration::from_secs(5);
                            bt_last_try = Instant::now();
                        }
                        Err(e) => {
                            // It may still be in update mode: no normal requests to it until
                            // Pause(false) or a new Flash.
                            if let (Some(b), Some(rt)) = (bt.take(), rt.as_ref()) {
                                b.disconnect(rt);
                            }
                            paused = true;
                            send(Ev::Connected(None));
                            send(Ev::Log(format!("Firmware update failed: {e}")));
                            send(Ev::Flash(FlashEv::Failed(e)));
                        }
                    }
                }
                Ok(c) if bt.is_some() => match c {
                    // The charger can't send its programs over Bluetooth (the Android app doesn't either).
                    Cmd::ReadProgram(_) | Cmd::Poll(_) | Cmd::Bluetooth(_) | Cmd::Pause(_) | Cmd::Flash { .. } => {}
                    // Android app (ProgramFragment): stop the slot, wait 500 ms, then the two halves 50 ms apart.
                    Cmd::WriteProgram(s, p) => {
                        let mask = 1u8 << s.min(3);
                        let [a, b2] = protocol::ble_program(mask, &p);
                        bt_queue.push_back((protocol::ble_start_stop(protocol::CMD_STOP, mask), 500));
                        bt_queue.push_back((a, 50));
                        bt_queue.push_back((b2, 300));
                    }
                    Cmd::Start(mask) => bt_queue.push_back((protocol::ble_start_stop(protocol::CMD_START, mask & 0x0F), 250)),
                    Cmd::Stop(mask) => bt_queue.push_back((protocol::ble_start_stop(protocol::CMD_STOP, mask & 0x0F), 250)),
                    Cmd::ReadSettings => {
                        bt_queue.push_back((protocol::ble_simple(protocol::CMD_GET_SETTINGS), 300));
                        bt_queue.push_back((protocol::ble_simple(protocol::CMD_VERSION), 300));
                    }
                    Cmd::WriteSettings(st) => {
                        bt_queue.push_back((protocol::ble_set_settings(&st), 300));
                        bt_queue.push_back((protocol::ble_simple(protocol::CMD_GET_SETTINGS), 300));
                    }
                    Cmd::FactoryReset => bt_queue.push_back((protocol::ble_simple(protocol::CMD_FACTORY_RESET), 500)),
                    Cmd::CalibrationReset => bt_queue.push_back((protocol::ble_simple(protocol::CMD_CALIBRATION_RESET), 500)),
                    Cmd::ReadVersion => bt_queue.push_back((protocol::ble_simple(protocol::CMD_VERSION), 300)),
                },
                Ok(c) => match c {
                    Cmd::ReadProgram(s) => queue.push_back(protocol::slot_request(protocol::CMD_READ_PROGRAM, s)),
                    Cmd::WriteProgram(s, p) => queue.push_back(protocol::write_program(s, &p)),
                    Cmd::Start(_) => queue.push_back(protocol::start_stop(protocol::CMD_START)),
                    Cmd::Stop(_) => queue.push_back(protocol::start_stop(protocol::CMD_STOP)),
                    Cmd::Poll(_) => {}
                    Cmd::Bluetooth(_) | Cmd::Pause(_) | Cmd::Flash { .. } => {}
                    // The original reads system data with slot byte 4 after the four programs.
                    Cmd::ReadVersion => queue.push_back(protocol::slot_request(protocol::CMD_SYSTEM, 4)),
                    // The Windows original has no settings over USB; these need Bluetooth.
                    Cmd::ReadSettings | Cmd::WriteSettings(_) | Cmd::FactoryReset | Cmd::CalibrationReset => {
                        send(Ev::Log("Charger settings are only available over Bluetooth".into()));
                    }
                },
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
            }
        }

        // Bluetooth link: poll status of each slot, read notifications.
        if let (Some(b), Some(rt)) = (bt.as_ref(), rt.as_ref()) {
            if !b.alive() || bt_last_rx.elapsed() >= BT_SILENCE {
                if let Some(b) = bt.take() {
                    b.disconnect(rt);
                }
                bt_last_try = Instant::now();
                send(Ev::Connected(None));
                send(Ev::Log("Bluetooth connection lost".into()));
                continue;
            }
            let now = Instant::now();
            let pkt = if now < bt_next {
                None
            } else if let Some((p, pause)) = bt_queue.pop_front() {
                bt_next = now + Duration::from_millis(pause);
                send(Ev::Log(format!("→ BT {}", hex(&p))));
                ble_log(&format!("-> {}", hex(&p)));
                Some(p)
            } else if last_send.elapsed() >= POLL {
                last_send = now;
                let p = protocol::ble_status_request(bt_slot);
                bt_slot = (bt_slot + 1) % 4;
                Some(p)
            } else {
                None
            };
            if let Some(pkt) = pkt {
                if let Err(e) = b.write(rt, &pkt) {
                    send(Ev::Log(format!("Bluetooth write failed: {e}")));
                }
            }
            while let Ok(n) = b.rx.recv_timeout(Duration::from_millis(20)) {
                bt_last_rx = Instant::now();
                match protocol::ble_status(&n) {
                    Some(st) => send(Ev::Status(st)),
                    None => {
                        // The charger answers a program with 0F 11 <mask> (BleThread.analyAvailable).
                        if n.len() > 2 && n[0] == 0x0F && n[1] == protocol::CMD_WRITE {
                            send(Ev::WriteAck);
                        }
                        if let Some(st) = protocol::parse_ble_settings(&n) {
                            send(Ev::Settings(st));
                        }
                        if let Some((firmware, hardware)) = protocol::parse_ble_version(&n) {
                            send(Ev::Version { firmware, hardware });
                        }
                        if n.len() > 2 && n[0] == 0x0F {
                            let ok = n[2] == 1;
                            match n[1] {
                                protocol::CMD_SET_SETTINGS => send(Ev::Done("Settings saved in the charger", ok)),
                                protocol::CMD_FACTORY_RESET => send(Ev::Done("Factory reset", ok)),
                                protocol::CMD_CALIBRATION_RESET => send(Ev::Done("Calibration reset", ok)),
                                _ => {}
                            }
                        }
                        if bt_raw_logged < 200 {
                            bt_raw_logged += 1;
                            send(Ev::Log(format!("← BT {}", hex(&n))));
                            ble_log(&format!("<- {}", hex(&n)));
                        }
                    }
                }
            }
            // A USB cable takes over: it can do everything.
            if last_try.elapsed() >= Duration::from_secs(1) {
                last_try = Instant::now();
                if let Some(api) = api.as_mut() {
                    let _ = api.refresh_devices();
                    if api.device_list().any(|d| d.vendor_id() == protocol::VID && d.product_id() == protocol::PID) {
                        if let Some(b) = bt.take() {
                            b.disconnect(rt);
                        }
                        send(Ev::Connected(None));
                    }
                }
            }
            continue;
        }

        // (Re)connect.
        if dev.is_none() && paused {
            queue.clear();
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        if dev.is_none() {
            if last_try.elapsed() >= Duration::from_secs(1) {
                last_try = Instant::now();
                if let Some(api) = api.as_mut() {
                    let _ = api.refresh_devices();
                    let path = api
                        .device_list()
                        .find(|d| d.vendor_id() == protocol::VID && d.product_id() == protocol::PID)
                        .map(|d| d.path().to_owned());
                    if let Some(path) = path {
                        match api.open_path(&path) {
                            Ok(d) => {
                                dev = Some(d);
                                send(Ev::Connected(Some(LinkKind::Usb)));
                                send(Ev::Log("Charger found".into()));
                            }
                            Err(e) => send(Ev::Log(format!("Open failed: {e}"))),
                        }
                    }
                }
            }
            if dev.is_none() && bt_on && bt_last_try.elapsed() >= Duration::from_secs(10) {
                if let Some(rt) = rt.as_ref() {
                    send(Ev::Log("Searching via Bluetooth…".into()));
                    match ble::connect(rt, Duration::from_secs(6)) {
                        Ok(b) => {
                            send(Ev::Log(format!("Bluetooth connected to {}", b.name)));
                            send(Ev::Connected(Some(LinkKind::Ble(b.name.clone()))));
                            bt_raw_logged = 0;
                            bt_last_rx = Instant::now();
                            ble_log(&format!("=== connected to {} ===", b.name));
                            bt_queue.clear();
                            bt = Some(b);
                            queue.clear();
                            continue;
                        }
                        Err(e) => send(Ev::Log(e)),
                    }
                }
                bt_last_try = Instant::now();
            }
            if dev.is_none() {
                queue.clear();
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        }
        let d = dev.as_ref().unwrap();

        // Send at most one packet per 250 ms, like the original's timer.
        let mut failed = false;
        if last_send.elapsed() >= POLL {
            // Always ask for live status when nothing else is queued, so a cell that is put in
            // shows its voltage and temperature even before a program is started.
            let pkt = queue.pop_front().or_else(|| {
                let p = protocol::slot_request(protocol::CMD_STATUS, poll_slot);
                poll_slot = (poll_slot + 1) % 4;
                Some(p)
            });
            if let Some(pkt) = pkt {
                last_send = Instant::now();
                if pkt[3] != protocol::CMD_STATUS {
                    send(Ev::Log(format!("→ {}", hex(&pkt[1..(pkt[2] as usize + 5).min(65)]))));
                }
                if let Err(e) = d.write(&pkt) {
                    send(Ev::Log(format!("Write failed: {e}")));
                    failed = true;
                }
            }
        }

        // Read replies.
        let mut buf = [0u8; 64];
        if !failed {
            match d.read_timeout(&mut buf, 20) {
                Ok(0) => {}
                Ok(n) => {
                    let r = Reply(&buf[..n]);
                    match r.cmd() {
                        protocol::ACK_WRITE => send(Ev::WriteAck),
                        protocol::CMD_READ_PROGRAM => {
                            send(Ev::Log(format!("← {}", hex(&buf[..31.min(n)]))));
                            let (slot, busy, program) = protocol::parse_program(&r);
                            send(Ev::Program { slot, busy, program });
                        }
                        protocol::CMD_STATUS => {
                            if protocol::status_checksum_ok(&r) {
                                send(Ev::Status(protocol::parse_status(&r)));
                            } else if bad_status < 20 {
                                bad_status += 1;
                                send(Ev::Log(format!("← status with bad checksum: {}", hex(&buf[..n.min(30)]))));
                            }
                        }
                        protocol::CMD_SYSTEM => match protocol::parse_usb_version(&r) {
                            Some((firmware, hardware)) => send(Ev::Version { firmware, hardware }),
                            None => send(Ev::Log(format!("← system data with bad checksum: {}", hex(&buf[..n.min(34)])))),
                        },
                        other => send(Ev::Log(format!("← unknown reply {other:02X}"))),
                    }
                }
                Err(e) => {
                    send(Ev::Log(format!("Read failed: {e}")));
                    failed = true;
                }
            }
        }
        if failed {
            dev = None;
            send(Ev::Connected(None));
        }
    }
}

const NO_USB: &str = "Connect the charger with the USB cable";

fn find_charger(api: &mut hidapi::HidApi) -> Option<std::ffi::CString> {
    let _ = api.refresh_devices();
    api.device_list()
        .find(|d| d.vendor_id() == protocol::VID && d.product_id() == protocol::PID)
        .map(|d| d.path().to_owned())
}

/// Writes `image` to the charger over USB (see flash.rs). With `enter` the charger (open in
/// `dev`) is first restarted in update mode; otherwise it is used, or opened, as it is.
fn flash_usb(
    api: Option<&mut hidapi::HidApi>,
    dev: &mut Option<hidapi::HidDevice>,
    image: &[u8],
    enter: bool,
    send: &dyn Fn(Ev),
) -> Result<(), String> {
    let image = flash::Image::new(image)?;
    let Some(api) = api else { return Err(NO_USB.into()) };
    let progress = |f: f32, t: &str| send(Ev::Flash(FlashEv::Progress(f, t.to_string())));
    if enter {
        let Some(d) = dev.take() else { return Err(NO_USB.into()) };
        progress(0.0, "Restarting the charger in update mode…");
        let mut pkt = [0u8; 65];
        pkt[1..].copy_from_slice(&flash::enter_update());
        send(Ev::Log(format!("→ {}", hex(&pkt[1..8]))));
        d.write(&pkt).map_err(|e| format!("Writing to the charger failed: {e}"))?;
        drop(d);
        // Seen on hardware: the charger does not visibly leave USB (same VID/PID in update
        // mode) and opening it again works. Stop waiting as soon as it is gone, else after 1.5 s.
        let end = Instant::now() + Duration::from_millis(1500);
        let mut gone = false;
        while !gone && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(200));
            gone = find_charger(api).is_none();
        }
        if !gone {
            send(Ev::Log("The charger did not disconnect – opening it again".into()));
        }
    }
    let d = match dev.take() {
        Some(d) => d,
        None => {
            progress(0.0, "Waiting for the charger in update mode…");
            let end = Instant::now() + Duration::from_secs(15);
            loop {
                if let Some(path) = find_charger(api) {
                    if let Ok(d) = api.open_path(&path) {
                        break d;
                    }
                }
                if Instant::now() >= end {
                    return Err(if enter { "The charger did not come back in update mode" } else { NO_USB }.into());
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    };
    send(Ev::Log("Charger in update mode – writing the firmware".into()));
    let mut link = HidLink { dev: &d, send };
    flash::run(&mut link, &image, Duration::from_millis(30), &mut |f, t| progress(f, t))
}

/// The charger in update mode for flash.rs: 32-byte reports after report id 0. Every packet
/// except the data (cmd 3), and every answer, goes to the log.
struct HidLink<'a> {
    dev: &'a hidapi::HidDevice,
    send: &'a dyn Fn(Ev),
}

impl flash::Link for HidLink<'_> {
    fn write(&mut self, data: &[u8]) -> Result<(), String> {
        if data.first() != Some(&3) {
            (self.send)(Ev::Log(format!("→ FW {}", hex(&data[..data.len().min(9)]))));
        }
        let mut b = Vec::with_capacity(data.len() + 1);
        b.push(0);
        b.extend_from_slice(data);
        self.dev.write(&b).map(|_| ()).map_err(|e| e.to_string())
    }

    fn read(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, String> {
        let mut buf = [0u8; 64];
        match self.dev.read_timeout(&mut buf, timeout.as_millis() as i32) {
            Ok(0) => Ok(None),
            Ok(n) => {
                (self.send)(Ev::Log(format!("← FW {}", hex(&buf[..n]))));
                Ok(Some(buf[..n].to_vec()))
            }
            Err(e) => Err(e.to_string()),
        }
    }
}

/// Append a line to ble-log.txt in the app's data folder (kept small).
fn ble_log(line: &str) {
    use std::io::Write;
    let path = crate::library::data_dir().join("ble-log.txt");
    if std::fs::metadata(&path).map_or(false, |m| m.len() > 512 * 1024) {
        let _ = std::fs::remove_file(&path);
    }
    let _ = std::fs::create_dir_all(crate::library::data_dir());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

#[cfg(test)]
mod pause_tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn wait_for(rx: &Receiver<Ev>, secs: u64, want: impl Fn(&Ev) -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end {
            if let Ok(e) = rx.recv_timeout(Duration::from_millis(100)) {
                if want(&e) {
                    return true;
                }
            }
        }
        false
    }

    /// Needs the charger on USB. While paused, somebody else (SkyRC's firmware tool) must be
    /// able to open the charger; afterwards the app must find it again.
    #[test]
    #[ignore]
    fn pause_lets_go_of_the_usb_charger() {
        let (ctx, crx) = channel();
        let (etx, erx) = channel();
        spawn(crx, etx, eframe::egui::Context::default());
        assert!(wait_for(&erx, 5, |e| matches!(e, Ev::Connected(Some(LinkKind::Usb)))), "charger not found on USB");
        let open = || {
            let api = hidapi::HidApi::new().unwrap();
            let path = api.device_list().find(|d| d.vendor_id() == protocol::VID && d.product_id() == protocol::PID).map(|d| d.path().to_owned());
            path.map(|p| api.open_path(&p).is_ok())
        };
        assert_eq!(open(), Some(false), "expected the charger to be taken while the app is connected");
        ctx.send(Cmd::Pause(true)).unwrap();
        assert!(wait_for(&erx, 3, |e| matches!(e, Ev::Connected(None))), "no disconnect after pause");
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(open(), Some(true), "the charger is still taken while paused");
        ctx.send(Cmd::Pause(false)).unwrap();
        assert!(wait_for(&erx, 5, |e| matches!(e, Ev::Connected(Some(LinkKind::Usb)))), "not reconnected after pause");
    }
}

#[cfg(test)]
mod live_flash {
    use super::*;

    /// REALLY writes firmware to the charger on USB. Only by hand:
    /// `FW_BIN=<file> FW_SHA256=<hex> cargo test live_flash -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_flash_real_charger() {
        use sha2::{Digest, Sha256};
        let path = std::env::var("FW_BIN").expect("FW_BIN");
        let want = std::env::var("FW_SHA256").expect("FW_SHA256");
        let image = std::fs::read(&path).unwrap();
        let got: String = Sha256::digest(&image).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(got, want, "hash of the firmware file");
        let enter = std::env::var("FW_NO_ENTER").is_err();
        let t0 = Instant::now();
        let stamp = |s: &str| println!("[{:7.2}] {s}", t0.elapsed().as_secs_f32());
        let (ctx, crx) = std::sync::mpsc::channel();
        let (etx, erx) = std::sync::mpsc::channel();
        spawn(crx, etx, eframe::egui::Context::default());
        // Before: connected over USB, version read, no slot busy.
        let mut version = None;
        let mut states = [None::<u8>; 4];
        let end = Instant::now() + Duration::from_secs(8);
        let mut asked = false;
        while Instant::now() < end && (version.is_none() || states.iter().any(|s| s.is_none())) {
            match erx.recv_timeout(Duration::from_millis(200)) {
                Ok(Ev::Connected(Some(LinkKind::Usb))) if !asked => {
                    ctx.send(Cmd::ReadVersion).unwrap();
                    asked = true;
                }
                Ok(Ev::Version { firmware, hardware }) => version = Some((firmware, hardware)),
                Ok(Ev::Status(s)) => states[(s.slot as usize).min(3)] = Some(s.state),
                _ => {}
            }
        }
        stamp(&format!("before: version {version:?}, slot states {states:?}"));
        if enter {
            assert!(version.is_some(), "no version read – not starting");
            assert!(states.iter().all(|s| *s == Some(0)), "a slot is not idle – not starting");
        }
        ctx.send(Cmd::Flash { image, enter }).unwrap();
        let mut last = -1.0f32;
        let ok = loop {
            match erx.recv_timeout(Duration::from_secs(400)) {
                Ok(Ev::Log(l)) => stamp(&format!("log: {l}")),
                Ok(Ev::Flash(FlashEv::Progress(f, t))) => {
                    if f - last >= 0.1 || f == 0.0 || f >= 1.0 {
                        last = f;
                        stamp(&format!("progress {:3.0}% {t}", f * 100.0));
                    }
                }
                Ok(Ev::Flash(FlashEv::Done)) => break true,
                Ok(Ev::Flash(FlashEv::Failed(e))) => {
                    stamp(&format!("FAILED: {e}"));
                    break false;
                }
                Ok(_) => {}
                Err(_) => {
                    stamp("no event for 400 s");
                    break false;
                }
            }
        };
        assert!(ok, "flash failed");
        stamp("DONE – waiting for the charger");
        let end = Instant::now() + Duration::from_secs(30);
        let mut after = None;
        while Instant::now() < end && after.is_none() {
            match erx.recv_timeout(Duration::from_millis(200)) {
                Ok(Ev::Connected(Some(LinkKind::Usb))) => {
                    stamp("connected again");
                    ctx.send(Cmd::ReadVersion).unwrap();
                }
                Ok(Ev::Version { firmware, hardware }) => after = Some((firmware, hardware)),
                Ok(Ev::Log(l)) => stamp(&format!("log: {l}")),
                _ => {}
            }
        }
        stamp(&format!("after: version {after:?}"));
        assert!(after.is_some(), "no version after the update");
    }
}
