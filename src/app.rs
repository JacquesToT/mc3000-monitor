use crate::claude;
use crate::library::{AppSettings, Library, Saved};
use crate::protocol::{self, ChargerSettings, Program, Status, CYCLE_MODES, MODE_CYCLE, TYPE_NAMES};
use crate::safety::{self, SafetySettings, Warning, WarningKind};
use crate::usb::{self, Cmd, Ev, FlashEv, LinkKind};
use eframe::egui::{self, Color32, Pos2, RichText, Stroke, Vec2};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

mod dbtab;
mod libphoto;
mod recognise;
mod share;

// Palette ("Grafiet"): every colour of the app comes from here.
const BG: Color32 = Color32::from_rgb(0x12, 0x14, 0x19);
/// The right-hand column (charger slots).
const SIDE: Color32 = Color32::from_rgb(0x1b, 0x1e, 0x25);
/// Cards and windows.
const SURFACE: Color32 = Color32::from_rgb(0x1f, 0x23, 0x2b);
/// Input fields and slot rows.
const FIELD: Color32 = Color32::from_rgb(0x25, 0x2a, 0x33);
const SELECTED: Color32 = Color32::from_rgb(0x2d, 0x32, 0x3d);
const HOVER: Color32 = Color32::from_rgb(0x23, 0x27, 0x30);
const LINE: Color32 = Color32::from_rgb(0x32, 0x37, 0x43);
const TEXT: Color32 = Color32::from_rgb(0xe6, 0xe8, 0xec);
const MUTED: Color32 = Color32::from_rgb(0x9a, 0xa1, 0xae);
const ACCENT: Color32 = Color32::from_rgb(0x5e, 0xb0, 0xef);
const ON_ACCENT: Color32 = Color32::from_rgb(0x0b, 0x1a, 0x26);
const CHIP: Color32 = Color32::from_rgb(0x2a, 0x2f, 0x3a);
const CHIP_TEXT: Color32 = Color32::from_rgb(0xc3, 0xc8, 0xd2);
const CHIP_ON: Color32 = Color32::from_rgb(0x24, 0x40, 0x5a);
const CHIP_ON_TEXT: Color32 = Color32::from_rgb(0xcf, 0xe6, 0xfb);
const GO: Color32 = Color32::from_rgb(0x3f, 0xb2, 0x7f);
const ON_GO: Color32 = Color32::from_rgb(0x0c, 0x1f, 0x17);
const READY_BG: Color32 = Color32::from_rgb(0x1d, 0x3a, 0x2e);
const READY_FG: Color32 = Color32::from_rgb(0x7f, 0xe0, 0xb0);
const WRONG_BG: Color32 = Color32::from_rgb(0x4a, 0x22, 0x25);
const WRONG_FG: Color32 = Color32::from_rgb(0xff, 0xa8, 0xa8);
const WARN: Color32 = Color32::from_rgb(0xd9, 0xb3, 0x6a);
/// The slot number's disc, the border of an empty slot and of the "+ Add" photo tile.
const DISC: Color32 = Color32::from_rgb(0x35, 0x3b, 0x47);
const DASH: Color32 = Color32::from_rgb(0x3d, 0x44, 0x51);
const DASH_ADD: Color32 = Color32::from_rgb(0x4a, 0x51, 0x60);
/// The connection dot when a charger is connected.
const ONLINE: Color32 = Color32::from_rgb(0x4c, 0xc3, 0x8a);
// Graph colours (Monitor tab).
const C_VOLT: Color32 = Color32::from_rgb(255, 210, 70);
const C_CUR: Color32 = Color32::from_rgb(90, 200, 255);
const C_CAP: Color32 = Color32::from_rgb(110, 220, 120);
const C_TEMP: Color32 = Color32::from_rgb(255, 90, 90);

// Font families (Inter): "medium" (500) and "semibold" (600) next to the regular proportional one.
const MEDIUM: &str = "medium";
const SEMIBOLD: &str = "semibold";
const MAX_SAMPLES: usize = 864_000;

/// A question the user has to answer before an action happens.
#[derive(Clone)]
enum Confirm {
    /// Start all slots with a cell (None) or one slot. `monitor`: go to the Monitor tab afterwards.
    Start { slot: Option<usize>, monitor: bool },
    /// Send the programs of these slots to the charger.
    Send { slots: Vec<usize> },
    /// Delete this program from the library.
    Delete(usize),
}

/// A firmware update by this app (see `flash_window`).
struct FlashUpdate {
    from: String,
    to: String,
    /// The verified file once downloaded, kept for "Try again". Some = sent to the charger.
    image: Option<Vec<u8>>,
    download: Option<Receiver<Result<Vec<u8>, String>>>,
    stage: FlashStage,
}

#[cfg_attr(feature = "appstore", allow(dead_code))]
enum FlashStage {
    Confirm,
    /// Downloading or writing: the step and 0..1.
    Busy(String, f32),
    Done,
    Failed(String),
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Monitor,
    Programs,
    Database,
    Charger,
}

#[derive(Clone, Copy)]
struct Sample {
    t: f32,
    mv: f32,
    ma: f32,
    mah: f32,
    temp: f32,
    /// Slot state (1 charge, 2 discharge, 3 rest, 4 done) and cycle number at this reading.
    state: u8,
    count: u8,
}

struct Slot {
    program: Option<Program>,
    unsent: bool,
    busy: bool,
    status: Option<Status>,
    history: Vec<Sample>,
    show: [bool; 4],
    /// Energy moved since the start (Wh) and the voltage sum for the average, from the samples.
    energy_wh: f64,
    v_sum: f64,
}

impl Default for Slot {
    fn default() -> Self {
        Slot {
            program: None,
            unsent: false,
            busy: false,
            status: None,
            history: Vec::new(),
            show: [true, true, false, false],
            energy_wh: 0.0,
            v_sum: 0.0,
        }
    }
}

pub struct App {
    tab: Tab,
    tx: Sender<Cmd>,
    rx: Receiver<Ev>,
    /// While the demo runs: the real worker's channels (it is paused, not stopped).
    real: Option<(Sender<Cmd>, Receiver<Ev>)>,
    connected: bool,
    ble: Option<String>,
    bt_on: bool,
    running: bool,
    idle_reads: u32,
    slots: [Slot; 4],
    lib: Library,
    selected: Option<usize>,
    /// The setting row that is open in the editor: (library program, setting).
    open_field: Option<(usize, Field)>,
    /// Words the library list is filtered on (name, battery type, mode, note).
    lib_filter: String,
    /// The cell size the program list is filtered on (read from the name and note of a program).
    lib_size: Option<&'static str>,
    db: dbtab::DbState,
    /// GitHub sign-in and the share / edit / delete window for the cell database.
    share: share::ShareState,
    libphoto: libphoto::LibPhotos,
    log: Vec<String>,
    toast: Option<(String, f64)>,
    /// The file dialog that is open (if any) and what to do with its result.
    picking: Option<(Receiver<Option<Vec<PathBuf>>>, Pick)>,
    show_log: bool,
    // Claude photo reader
    api_key: String,
    key_saved: bool,
    model: String,
    rec: recognise::Recognise,
    // Charger settings (Bluetooth)
    settings: Option<ChargerSettings>,
    settings_edit: ChargerSettings,
    version: Option<(String, String)>,
    confirm_reset: Option<usize>,
    confirm: Option<Confirm>,
    /// The charger is released for SkyRC's firmware tool (see `firmware_window`).
    fw_update: bool,
    app_settings: AppSettings,
    alarms: safety::AlarmState,
    /// Set when an alarm stopped all slots automatically (shown in the alarm bar).
    auto_stopped: bool,
    /// Monitor: the slot shown large (clicked), or None for all four.
    detail: Option<usize>,
    // Firmware check
    fw_latest: crate::firmware::Latest,
    fw_rx: Option<Receiver<Result<crate::firmware::Latest, String>>>,
    fw_error: Option<String>,
    flash: Option<FlashUpdate>,
    // --screenshot
    shot_path: Option<PathBuf>,
    frames: u32,
    shot_requested: bool,
}

/// What a file dialog is for; the follow-up runs in a later frame (see `App::pick`).
enum Pick {
    /// Photos for the Claude window.
    RecPhotos,
    /// A photo to replace `old` in library program `i` (named `name`).
    LibReplace { i: usize, name: String, old: String },
    /// Photos to add to library program `i` (named `name`).
    LibAdd { i: usize, name: String },
    /// Photos for the share window.
    SharePhotos,
    /// A photo to replace photo `k` of the share window.
    ShareReplace(usize),
    Csv,
    ImportLib,
    ExportLib,
}

#[derive(Clone, Copy)]
enum PickMode {
    One,
    Many,
    Save,
}

impl App {
    /// Opens a file dialog without blocking `update`: a synchronous dialog spins a nested run
    /// loop inside winit's event handler, which can abort the app. The result arrives in
    /// `pick_poll`. Does nothing while a dialog is already open.
    fn pick(&mut self, ctx: &egui::Context, dialog: rfd::AsyncFileDialog, mode: PickMode, what: Pick) {
        if self.picking.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let r = futures::executor::block_on(async {
                match mode {
                    PickMode::One => dialog.pick_file().await.map(|h| vec![h.path().to_path_buf()]),
                    PickMode::Many => dialog.pick_files().await.map(|v| v.iter().map(|h| h.path().to_path_buf()).collect()),
                    PickMode::Save => dialog.save_file().await.map(|h| vec![h.path().to_path_buf()]),
                }
            });
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.picking = Some((rx, what));
    }

    /// Picks up the result of the open file dialog; a cancelled dialog does nothing.
    fn pick_poll(&mut self, ctx: &egui::Context) {
        let Some((rx, _)) = &self.picking else { return };
        let r = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(_) => None,
        };
        let Some((_, what)) = self.picking.take() else { return };
        let Some(mut paths) = r.filter(|p| !p.is_empty()) else { return };
        match what {
            Pick::RecPhotos => self.rec_add_photos(ctx, paths),
            Pick::LibAdd { i, name } => {
                if self.lib.programs.get(i).map_or(false, |p| p.name == name) {
                    self.lib_photo_add(ctx, i, paths);
                }
            }
            Pick::LibReplace { i, name, old } => {
                if self.lib.programs.get(i).map_or(false, |p| p.name == name && p.photos.contains(&old)) {
                    self.lib_photo_spawn(ctx, i, paths.remove(0), libphoto::Place::Instead(old));
                }
            }
            Pick::SharePhotos => self.share_add_photos(ctx, paths),
            Pick::ShareReplace(k) => self.share_replace_photo(ctx, k, paths.remove(0)),
            Pick::Csv => self.write_csv(ctx, paths.remove(0)),
            Pick::ImportLib => self.import_lib(ctx, paths.remove(0)),
            Pick::ExportLib => self.export_lib(ctx, paths.remove(0)),
        }
    }

    pub fn new(cc: &eframe::CreationContext<'_>, shot_path: Option<PathBuf>) -> Self {
        cc.egui_ctx.set_fonts(fonts());
        let mut style = (*cc.egui_ctx.style()).clone();
        style.visuals = visuals();
        use egui::{FontId, TextStyle};
        style.text_styles = [
            (TextStyle::Small, FontId::proportional(12.0)),
            (TextStyle::Body, FontId::proportional(14.0)),
            (TextStyle::Button, FontId::proportional(14.0)),
            (TextStyle::Monospace, FontId::monospace(12.0)),
            (TextStyle::Heading, semibold(16.0)),
        ]
        .into();
        style.spacing.item_spacing = Vec2::new(8.0, 6.0);
        style.spacing.button_padding = Vec2::new(10.0, 4.0);
        cc.egui_ctx.set_style(style);

        let (ctx_tx, worker_rx) = channel();
        let (worker_tx, ctx_rx) = channel();
        usb::spawn(worker_rx, worker_tx, cc.egui_ctx.clone());
        // Bluetooth on at start: asked for, or the automatic search (not for screenshots; on macOS
        // only inside the app bundle, where Bluetooth is allowed).
        #[cfg(all(target_os = "macos", not(feature = "appstore")))]
        let bt_allowed = crate::macapp::in_bundle();
        #[cfg(any(not(target_os = "macos"), feature = "appstore"))]
        let bt_allowed = true;
        let demo_start = std::env::args().any(|a| a == "--demo");
        let bt_start = !demo_start
            && (std::env::args().any(|a| a == "--bluetooth")
                || (shot_path.is_none() && bt_allowed && crate::library::auto_bluetooth()));
        if bt_start {
            let _ = ctx_tx.send(Cmd::Bluetooth(true));
        }

        let key = claude::load_key();
        let lib = Library::load();
        let selected = if lib.programs.is_empty() { None } else { Some(0) };
        let a = App {
            tab: if std::env::args().any(|a| a == "--programs") {
                Tab::Programs
            } else if std::env::args().any(|a| a == "--database") {
                Tab::Database
            } else if std::env::args().any(|a| a == "--charger") {
                Tab::Charger
            } else {
                Tab::Monitor
            },
            tx: ctx_tx,
            rx: ctx_rx,
            real: None,
            connected: false,
            ble: None,
            bt_on: bt_start,
            running: false,
            idle_reads: 0,
            slots: Default::default(),
            lib,
            selected,
            open_field: None,
            lib_filter: String::new(),
            lib_size: None,
            db: Default::default(),
            share: Default::default(),
            libphoto: Default::default(),
            log: Vec::new(),
            toast: None,
            picking: None,
            show_log: false,
            key_saved: key.is_some(),
            api_key: key.unwrap_or_default(),
            model: claude::DEFAULT_MODEL.to_string(),
            rec: Default::default(),
            settings: None,
            settings_edit: ChargerSettings::default(),
            version: None,
            confirm_reset: None,
            confirm: None,
            fw_update: false,
            app_settings: AppSettings::load(),
            alarms: Default::default(),
            auto_stopped: false,
            detail: std::env::args().position(|a| a == "--slot").and_then(|k| std::env::args().nth(k + 1)).and_then(|v| v.parse::<usize>().ok()).filter(|v| (1..=4).contains(v)).map(|v| v - 1),
            fw_latest: crate::firmware::Latest::known(),
            fw_rx: None,
            fw_error: None,
            flash: None,
            shot_path,
            frames: 0,
            shot_requested: false,
        };
        let mut a = a;
        if demo_start {
            a.enter_demo(&cc.egui_ctx);
        }
        a
    }

    /// Switch to the simulated charger: the real worker lets go of the charger and waits.
    fn enter_demo(&mut self, ctx: &egui::Context) {
        if self.real.is_some() {
            return;
        }
        self.send(Cmd::Pause(true));
        let (tx, worker_rx) = channel();
        let (worker_tx, rx) = channel();
        crate::demo::spawn(worker_rx, worker_tx, ctx.clone());
        let real_tx = std::mem::replace(&mut self.tx, tx);
        let real_rx = std::mem::replace(&mut self.rx, rx);
        self.real = Some((real_tx, real_rx));
        self.clear_charger_state();
    }

    /// Back to the real worker; the demo thread ends when its channel is dropped.
    fn leave_demo(&mut self) {
        let Some((tx, rx)) = self.real.take() else { return };
        self.tx = tx;
        self.rx = rx;
        // What the paused worker said when it let go is of no interest now.
        while self.rx.try_recv().is_ok() {}
        self.clear_charger_state();
        for s in &mut self.slots {
            s.program = None;
            s.unsent = false;
        }
        self.send(Cmd::Pause(false));
    }

    /// Forget readings, graphs and what was read from the charger we switch away from.
    fn clear_charger_state(&mut self) {
        self.connected = false;
        self.ble = None;
        self.running = false;
        self.idle_reads = 0;
        self.settings = None;
        self.version = None;
        self.alarms.dismiss_all();
        self.auto_stopped = false;
        for s in &mut self.slots {
            s.status = None;
            s.busy = false;
            s.history.clear();
            s.energy_wh = 0.0;
            s.v_sum = 0.0;
        }
    }

    fn say(&mut self, ctx: &egui::Context, msg: impl Into<String>) {
        self.toast = Some((msg.into(), ctx.input(|i| i.time) + 4.0));
    }

    fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }

    /// Sets `program` for slot `i` without sending it (as dropping one there). False, with a
    /// message, while the slot is busy.
    fn put_in_slot(&mut self, ctx: &egui::Context, i: usize, program: Program) -> bool {
        let running = self.slots[i].busy || self.slots[i].status.as_ref().map_or(false, |st| st.state > 0 && st.state < 4);
        if running {
            self.say(ctx, format!("Slot {} is busy – stop it before changing its program", i + 1));
            return false;
        }
        self.slots[i].program = Some(program);
        self.slots[i].unsent = true;
        true
    }

    fn save_lib(&mut self, ctx: &egui::Context) {
        if let Err(e) = self.lib.save() {
            self.say(ctx, format!("Saving the library failed: {e}"));
        }
    }

    fn handle_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                Ev::Connected(Some(LinkKind::Ble(name))) => {
                    self.connected = false;
                    self.running = false;
                    self.ble = Some(name);
                    self.say(ctx, if self.real.is_some() { "Demo charger connected" } else { "Bluetooth connected" });
                    // As the Android app: read the charger's settings and version on connect.
                    self.send(Cmd::ReadSettings);
                }
                Ev::Connected(link) => {
                    let c = link.is_some();
                    let was_ble = self.ble.take().is_some();
                    let was_busy = self.running
                        || self.slots.iter().any(|s| s.status.as_ref().map_or(false, |x| matches!(x.state, 1..=3)));
                    self.connected = c;
                    if !c {
                        // No link: the last readings are stale, don't show them as live.
                        for s in &mut self.slots {
                            s.status = None;
                            s.busy = false;
                        }
                    }
                    if !c && was_busy {
                        let lost = safety::Alarm {
                            slot: None,
                            kind: safety::AlarmKind::ConnectionLost,
                            text: "Connection to the charger lost while a slot was busy".into(),
                        };
                        self.alarms.raise(vec![lost], &self.app_settings.safety);
                    }
                    if c {
                        for s in 0..4 {
                            self.send(Cmd::ReadProgram(s));
                        }
                        self.send(Cmd::ReadVersion);
                        self.say(ctx, "Charger connected – reading programs");
                    } else if !was_ble || !self.bt_on {
                        self.running = false;
                        // During a firmware update the window says what happens.
                        if self.flash.is_none() {
                            self.say(ctx, "Connection to the charger lost");
                        }
                    }
                }
                Ev::Program { slot, busy, program } => {
                    if let Some(s) = self.slots.get_mut(slot as usize) {
                        s.program = Some(program);
                        s.unsent = false;
                        s.busy = busy;
                        if busy && !self.running {
                            self.running = true;
                            self.idle_reads = 0;
                            self.send(Cmd::Poll(true));
                        }
                    }
                }
                Ev::Status(st) => self.on_status(ctx, st),
                Ev::WriteAck => self.say(ctx, "Program stored in the charger"),
                Ev::Settings(st) => {
                    self.settings_edit = st.clone();
                    self.settings = Some(st);
                }
                Ev::Version { firmware, hardware } => self.version = Some((firmware, hardware)),
                Ev::Done(what, ok) => {
                    self.say(ctx, if ok { format!("{what}: done") } else { format!("{what}: refused by the charger") });
                }
                Ev::Log(l) => {
                    // With --screenshot, also keep the log beside the picture (for checking).
                    if let Some(p) = &self.shot_path {
                        use std::io::Write;
                        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p.with_extension("log")) {
                            let _ = writeln!(f, "{l}");
                        }
                    }
                    self.log.push(l);
                    if self.log.len() > 300 {
                        self.log.remove(0);
                    }
                }
                Ev::Flash(e) => {
                    if let Some(f) = &mut self.flash {
                        f.stage = match e {
                            FlashEv::Progress(p, step) => FlashStage::Busy(step, p),
                            FlashEv::Done => {
                                // Read again when the charger is back (on connect).
                                self.version = None;
                                FlashStage::Done
                            }
                            FlashEv::Failed(e) => FlashStage::Failed(e),
                        };
                    }
                }
            }
        }
        if let Some(f) = &mut self.flash {
            if let Some(Ok(r)) = f.download.as_ref().map(|rx| rx.try_recv()) {
                f.download = None;
                match r {
                    Ok(image) => {
                        f.image = Some(image.clone());
                        f.stage = FlashStage::Busy("Restarting the charger in update mode…".into(), 0.0);
                        let _ = self.tx.send(Cmd::Flash { image, enter: true });
                    }
                    Err(e) => f.stage = FlashStage::Failed(e),
                }
            }
        }
        if let Some(rx) = &self.fw_rx {
            if let Ok(r) = rx.try_recv() {
                self.fw_rx = None;
                match r {
                    Ok(l) => {
                        self.fw_latest = l;
                        self.fw_error = None;
                    }
                    Err(e) => self.fw_error = Some(e),
                }
            }
        }
    }

    fn on_status(&mut self, ctx: &egui::Context, st: Status) {
        let i = st.slot as usize;
        if i >= 4 {
            return;
        }
        let live = safety::check_live(self.slots[i].program.as_ref(), &st, &self.app_settings.safety);
        let slot = &mut self.slots[i];
        if st.state > 0 && st.state < 128 {
            // One sample per status read (once a second per slot), on a continuous time axis.
            if slot.history.len() < MAX_SAMPLES {
                let t = slot.history.last().map_or(0.0, |l| l.t + 1.0);
                slot.history.push(Sample {
                    t,
                    mv: st.mv as f32,
                    ma: st.ma as f32,
                    mah: st.mah_tenths as f32 / 10.0,
                    temp: st.temp_tenths as f32 / 10.0,
                    state: st.state,
                    count: st.count,
                });
                // Energy (manual: SOV "Energy") and average voltage, one read per second.
                if st.state == 1 || st.state == 2 {
                    slot.energy_wh += st.mv as f64 * st.ma as f64 / 1e6 / 3600.0;
                }
                slot.v_sum += st.mv as f64 / 1000.0;
            }
        }
        let active = st.state > 0 && st.state < 4;
        slot.status = Some(st);
        // A program started on the charger itself also counts as running.
        if active && !self.running {
            self.running = true;
            self.idle_reads = 0;
        }
        // Stop detection as in the original: all four slots idle for more than 16 reads.
        if self.running {
            let all_idle = self
                .slots
                .iter()
                .all(|s| s.status.as_ref().map_or(true, |x| x.state == 0));
            if all_idle {
                self.idle_reads += 1;
                if self.idle_reads > 16 {
                    self.running = false;
                    self.idle_reads = 0;
                    self.send(Cmd::Poll(false));
                }
            } else {
                self.idle_reads = 0;
            }
        }
        if self.alarms.raise(live, &self.app_settings.safety) {
            self.auto_stopped = true;
            self.stop(ctx);
        }
    }

    /// The bar across the top while the demo runs.
    fn demo_bar(&mut self, ctx: &egui::Context) {
        if self.real.is_none() {
            return;
        }
        let mut leave = false;
        egui::TopBottomPanel::top("demo")
            .frame(egui::Frame::default().fill(SURFACE).inner_margin(egui::Margin::symmetric(24, 8)))
            .show_separator_line(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Demo – simulated charger. Nothing is sent to a real charger.").strong().color(WARN));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Leave demo").clicked() {
                            leave = true;
                        }
                    });
                });
            });
        if leave {
            self.leave_demo();
        }
    }

    /// The red bar under the top bar: one line per active alarm, until dismissed.
    fn alarm_bar(&mut self, ctx: &egui::Context) {
        if self.alarms.active().is_empty() {
            return;
        }
        let lines: Vec<String> = self
            .alarms
            .active()
            .iter()
            .map(|a| match a.slot {
                Some(s) => format!("Slot {}: {}", s + 1, a.text),
                None => a.text.clone(),
            })
            .collect();
        let mut dismiss = false;
        egui::TopBottomPanel::top("alarm")
            .frame(egui::Frame::default().fill(WRONG_BG).inner_margin(egui::Margin::symmetric(24, 8)))
            .show_separator_line(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        for l in &lines {
                            ui.add(egui::Label::new(RichText::new(format!("⚠ {l}")).strong().color(WRONG_FG)).wrap());
                        }
                        if self.auto_stopped {
                            ui.label(RichText::new("All slots were stopped.").color(WRONG_FG));
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Dismiss").clicked() {
                            dismiss = true;
                        }
                    });
                });
            });
        if dismiss {
            self.alarms.dismiss_all();
            self.auto_stopped = false;
        }
    }

    /// USB or Bluetooth: programs can be sent and slots started.
    fn can_send(&self) -> bool {
        self.connected || self.ble.is_some()
    }

    fn start(&mut self, ctx: &egui::Context) {
        if !self.can_send() {
            self.say(ctx, "No charger found. Connect the MC3000 via USB or turn on Bluetooth.");
            return;
        }
        // Over Bluetooth only the slots with a cell are started (as the Android app does per
        // slot); over USB the original's command starts all slots.
        let mut mask = 0u8;
        for i in 0..4 {
            if self.slots[i].status.as_ref().map_or(false, |st| st.mv >= 200) {
                mask |= 1 << i;
            }
        }
        if !self.connected && mask == 0 {
            self.say(ctx, "There is no cell in the charger – nothing to start.");
            return;
        }
        for i in 0..4 {
            if self.slots[i].unsent {
                if let Some(p) = self.slots[i].program.clone() {
                    self.send(Cmd::WriteProgram(i as u8, p));
                    self.slots[i].unsent = false;
                }
            }
            self.slots[i].history.clear();
            self.slots[i].energy_wh = 0.0;
            self.slots[i].v_sum = 0.0;
            self.slots[i].status = None;
        }
        self.send(Cmd::Start(mask));
        self.send(Cmd::Poll(true));
        self.running = true;
        self.idle_reads = 0;
        self.say(ctx, "Started");
    }

    /// Start or stop one slot (the charger's slot button; Bluetooth only, as the Android app).
    fn start_slot(&mut self, ctx: &egui::Context, i: usize) {
        if self.slots[i].unsent {
            if let Some(p) = self.slots[i].program.clone() {
                self.send(Cmd::WriteProgram(i as u8, p));
                self.slots[i].unsent = false;
            }
        }
        self.slots[i].history.clear();
        self.slots[i].energy_wh = 0.0;
        self.slots[i].v_sum = 0.0;
        self.send(Cmd::Start(1 << i));
        self.running = true;
        self.idle_reads = 0;
        self.say(ctx, format!("Slot {} started", i + 1));
    }

    fn stop_slot(&mut self, ctx: &egui::Context, i: usize) {
        self.send(Cmd::Stop(1 << i));
        self.say(ctx, format!("Slot {} stopped", i + 1));
    }

    fn stop(&mut self, ctx: &egui::Context) {
        self.send(Cmd::Stop(0x0F));
        self.running = false;
        self.send(Cmd::Poll(false));
        self.say(ctx, "Stopped");
    }

    /// Warnings for the program in slot `i`, with the slot's measured status when connected.
    fn slot_warnings(&self, i: usize) -> Vec<Warning> {
        let Some(p) = &self.slots[i].program else { return Vec::new() };
        let st = if self.can_send() { self.slots[i].status.as_ref() } else { None };
        safety::check_program(p, st, &self.app_settings.safety)
    }

    /// The library entry for the program in slot `i` that came from the database and has not
    /// been marked as checked (the slot's program is matched to the library by content).
    fn slot_unchecked(&self, i: usize) -> Option<&Saved> {
        let p = self.slots[i].program.as_ref()?;
        self.lib.programs.iter().find(|s| &s.program == p && s.unchecked())
    }

    /// The slots a start would run: the one slot, or every slot with a cell (over USB, with
    /// no status yet, every slot with a program).
    fn start_targets(&self, slot: Option<usize>) -> Vec<usize> {
        match slot {
            Some(i) => vec![i],
            None => (0..4)
                .filter(|&i| match &self.slots[i].status {
                    Some(st) => st.mv >= 200 || (st.state > 0 && st.state < 128),
                    None => self.connected && self.slots[i].program.is_some(),
                })
                .collect(),
        }
    }

    /// The lines of the start button: "Start 1 & 2", "with <program>", and a line for every
    /// further program ("and 3 with <program>").
    fn start_lines(&self) -> Vec<String> {
        let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
        for i in self.start_targets(None) {
            let name = match &self.slots[i].program {
                Some(_) => self.slot_program_text(i, true).0,
                None => "the program set on the charger".to_string(),
            };
            match groups.iter_mut().find(|g| g.0 == name) {
                Some(g) => g.1.push(i),
                None => groups.push((name, vec![i])),
            }
        }
        if groups.is_empty() {
            return vec!["Start".into(), "no cell in the charger".into()];
        }
        let mut lines = Vec::new();
        for (k, (name, slots)) in groups.iter().enumerate() {
            let n: Vec<String> = slots.iter().map(|i| (i + 1).to_string()).collect();
            let list = match n.split_last() {
                Some((last, rest)) if !rest.is_empty() => format!("{} & {last}", rest.join(", ")),
                _ => n.concat(),
            };
            if k == 0 {
                lines.push(format!("Start {list}"));
                lines.push(format!("with {name}"));
            } else {
                lines.push(format!("and {list} with {name}"));
            }
        }
        lines
    }

    /// The big start button (a stop button while running), `w` wide. `monitor`: go to the
    /// Monitor tab after starting.
    fn start_button(&mut self, ui: &mut egui::Ui, w: f32, monitor: bool) {
        let ctx = ui.ctx().clone();
        let (lines, fill, color) = if self.running {
            (vec!["Stop all slots".to_string()], WRONG_BG, WRONG_FG)
        } else {
            (self.start_lines(), GO, ON_GO)
        };
        let fonts: Vec<egui::FontId> =
            (0..lines.len()).map(|k| if k == 0 { semibold(15.0) } else { egui::FontId::proportional(13.0) }).collect();
        let galleys: Vec<_> = lines
            .iter()
            .zip(&fonts)
            .map(|(l, f)| ui.fonts(|fo| fo.layout(l.clone(), f.clone(), color, w - 28.0)))
            .collect();
        let h = 28.0 + galleys.iter().map(|g| g.size().y).sum::<f32>() + 2.0 * (galleys.len() as f32 - 1.0);
        let (rect, r) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::click());
        let fill = if r.hovered() { fill.lerp_to_gamma(Color32::WHITE, 0.08) } else { fill };
        ui.painter().rect_filled(rect, 10.0, fill);
        let mut y = rect.top() + 14.0;
        for g in galleys {
            let gh = g.size().y;
            ui.painter().galley(Pos2::new(rect.left() + 14.0, y), g, color);
            y += gh + 2.0;
        }
        let tip = if self.running {
            "Stop every slot"
        } else {
            "Start first sends unsent slots to the charger, then starts every slot that holds a cell."
        };
        if r.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            if self.running {
                self.stop(&ctx);
            } else {
                self.request_start(&ctx, None, monitor);
            }
        }
    }

    /// Ask for confirmation before starting (the start itself runs after "Start").
    fn request_start(&mut self, ctx: &egui::Context, slot: Option<usize>, monitor: bool) {
        // Nothing to confirm when the start only reports why it cannot happen.
        if slot.is_none() && (!self.can_send() || (!self.connected && self.start_targets(None).is_empty())) {
            self.start(ctx);
            return;
        }
        self.confirm = Some(Confirm::Start { slot, monitor });
    }

    fn do_send(&mut self, slots: &[usize]) {
        for &i in slots {
            if let Some(p) = self.slots[i].program.clone() {
                self.send(Cmd::WriteProgram(i as u8, p));
                self.slots[i].unsent = false;
            }
        }
    }

    /// Send straight away, or ask first when a program has warnings.
    fn request_send(&mut self, slots: Vec<usize>) {
        if slots.iter().any(|&i| !self.slot_warnings(i).is_empty() || self.slot_unchecked(i).is_some()) {
            self.confirm = Some(Confirm::Send { slots });
        } else {
            self.do_send(&slots);
        }
    }

    /// The confirmation window; drawn from `update`, so it works on every tab.
    fn confirm_window(&mut self, ctx: &egui::Context) {
        let Some(c) = self.confirm.clone() else { return };
        let describe = |this: &Self, i: usize| -> (String, Vec<Warning>, Vec<String>) {
            let text = match &this.slots[i].program {
                Some(p) => format!("Slot {}  {}", i + 1, p.summary()),
                None => format!("Slot {}  (program not known)", i + 1),
            };
            let notes = match this.slot_unchecked(i) {
                Some(_) => vec!["This program comes from the community database and you have not marked it as checked. Compare it with the label on the cell.".to_string()],
                None => Vec::new(),
            };
            (text, this.slot_warnings(i), notes)
        };
        match &c {
            Confirm::Start { slot, .. } => {
                let rows: Vec<_> = self.start_targets(*slot).into_iter().map(|i| describe(self, i)).collect();
                let warn = rows.iter().any(|r| !r.1.is_empty() || !r.2.is_empty());
                let intro = if rows.is_empty() { "The charger starts every slot with the program stored in it." } else { "These slots will start:" };
                self.draw_confirm(ctx, "Start charging?", intro, &rows, if warn { "Start anyway" } else { "Start" }, warn, c.clone());
            }
            Confirm::Send { slots } => {
                let rows: Vec<_> = slots.iter().map(|&i| describe(self, i)).collect();
                self.draw_confirm(ctx, "Send to the charger?", "These programs are sent to the charger:", &rows, "Send anyway", true, c.clone());
            }
            Confirm::Delete(i) => {
                let Some(s) = self.lib.programs.get(*i) else {
                    self.confirm = None;
                    return;
                };
                let title = format!("Delete ‘{}’?", s.name);
                self.draw_confirm(ctx, &title, "This program is removed from the library.", &[], "Delete", true, c.clone());
            }
        }
    }

    /// Shown while the charger is released for SkyRC's firmware tool. That tool needs the
    /// charger for itself: while this app holds the USB connection it does not find it.
    fn firmware_window(&mut self, ctx: &egui::Context) {
        if !self.fw_update {
            return;
        }
        let (mut quit, mut back) = (false, false);
        egui::Window::new("Updating the charger's firmware")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_max_width(480.0);
                ui.label("MC3000 Monitor has let go of the charger, so SkyRC's MC3000 Firmware Update tool can reach it.");
                ui.add_space(6.0);
                ui.label(RichText::new("It is best to quit MC3000 Monitor before you update.").font(semibold(14.0)));
                ui.add(egui::Label::new(RichText::new("The update tool needs the charger for itself. With this app closed nothing can get in its way, and an update that is interrupted can leave the charger unusable.").color(MUTED)).wrap());
                ui.add_space(6.0);
                for step in [
                    "1. Stop all slots and take the batteries out.",
                    "2. Connect the charger with the USB cable (a firmware update does not work over Bluetooth).",
                    "3. Quit MC3000 Monitor, open the update tool and follow its steps.",
                    "4. Do not unplug the charger until the tool says it is done. Then open MC3000 Monitor again.",
                ] {
                    ui.add(egui::Label::new(step).wrap());
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.add(go_button("Quit MC3000 Monitor")).clicked() {
                        quit = true;
                    }
                    if ui.button("Keep it open – reconnect when I am done").clicked() {
                        back = true;
                    }
                });
            });
        if quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if back {
            self.fw_update = false;
            self.send(Cmd::Pause(false));
        }
    }

    /// A firmware update by this app over USB: confirm, download and check the file, write it.
    /// While busy the window has no buttons and cannot be closed.
    fn flash_window(&mut self, ctx: &egui::Context) {
        let Some(f) = &self.flash else { return };
        let slot_busy = self.running || self.slots.iter().any(|s| s.busy || s.status.as_ref().map_or(false, |x| matches!(x.state, 1..=3)));
        let sent = f.image.is_some();
        let (mut start, mut retry, mut close) = (false, false, false);
        let mut to = f.to.clone();
        egui::Window::new("Update the charger's firmware")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_max_width(480.0);
                match &f.stage {
                    FlashStage::Confirm => {
                        ui.horizontal(|ui| {
                            ui.label("Firmware version");
                            egui::ComboBox::from_id_salt("flash_version").selected_text(format!("V{to}")).show_ui(ui, |ui| {
                                for v in crate::firmware::verified_versions() {
                                    ui.selectable_value(&mut to, v.to_string(), format!("V{v}"));
                                }
                            });
                        });
                        ui.label(format!("This app installs firmware V{to} in the charger (now V{}).", f.from));
                        let (have, want) = (crate::firmware::hundredths(&f.from), crate::firmware::hundredths(&to));
                        if let (Some(h), Some(w)) = (have, want) {
                            if w < h {
                                ui.label(RichText::new("This installs an older version.").color(MUTED));
                            } else if w == h {
                                ui.label(RichText::new("This reinstalls the same version.").color(MUTED));
                            }
                        }
                        ui.add_space(6.0);
                        for line in [
                            "Stop all slots and take the batteries out.",
                            "Use the USB cable, and do not unplug it or close this app during the update.",
                            "It takes about two and a half minutes.",
                            "The old firmware cannot be saved first. Afterwards only versions SkyRC offers can be installed.",
                            "If it fails, the charger stays in update mode and you can try again (or use SkyRC's tool).",
                        ] {
                            ui.add(egui::Label::new(format!("•  {line}")).wrap());
                        }
                        ui.add_space(10.0);
                        if slot_busy {
                            ui.label(RichText::new("A slot is running – stop all slots before you update.").color(WARN));
                        }
                        ui.horizontal(|ui| {
                            if ui.add_enabled(!slot_busy, go_button("Start update")).on_disabled_hover_text("Stop all slots first").clicked() {
                                start = true;
                            }
                            if ui.button("Cancel").clicked() {
                                close = true;
                            }
                        });
                    }
                    FlashStage::Busy(step, p) => {
                        ui.label(RichText::new("Do not unplug the charger or close this app.").font(semibold(14.0)));
                        ui.add_space(6.0);
                        ui.label(step);
                        ui.add(egui::ProgressBar::new(*p).show_percentage().animate(true));
                    }
                    FlashStage::Done => {
                        ui.label(RichText::new("✔ Firmware updated").color(C_CAP).strong());
                        ui.label(RichText::new("The charger restarts; its version is read again as soon as it is back.").color(MUTED));
                        ui.add_space(10.0);
                        if ui.add(go_button("Close")).clicked() {
                            close = true;
                        }
                    }
                    FlashStage::Failed(e) => {
                        ui.label(RichText::new("The update did not finish").color(C_TEMP).strong());
                        ui.add(egui::Label::new(e.as_str()).wrap());
                        ui.add_space(6.0);
                        let next = if sent {
                            "The charger may still be in update mode. Click Try again, or close this window and use SkyRC's update tool: \
                             MC3000 Monitor stays away from the charger until you reconnect it."
                        } else {
                            "Nothing was sent to the charger."
                        };
                        ui.add(egui::Label::new(RichText::new(next).color(MUTED)).wrap());
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if ui.add(go_button("Try again")).clicked() {
                                retry = true;
                            }
                            if ui.button("Close").clicked() {
                                close = true;
                            }
                        });
                    }
                }
            });
        let Some(f) = &mut self.flash else { return };
        f.to = to;
        if start || (retry && !sent) {
            let latest = self.fw_latest.clone();
            let version = f.to.clone();
            let (tx, rx) = channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(crate::firmware::download_image(&latest, &version));
                ctx.request_repaint();
            });
            f.download = Some(rx);
            f.stage = FlashStage::Busy("Downloading the firmware from skyrc.com…".into(), 0.0);
        } else if retry {
            if let Some(image) = f.image.clone() {
                f.stage = FlashStage::Busy("Waiting for the charger in update mode…".into(), 0.0);
                self.send(Cmd::Flash { image, enter: false });
            }
        } else if close {
            // After a failed write the worker stays away from the charger: show how to go on.
            if sent && matches!(f.stage, FlashStage::Failed(_)) {
                self.fw_update = true;
            }
            self.flash = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_confirm(
        &mut self,
        ctx: &egui::Context,
        title: &str,
        intro: &str,
        rows: &[(String, Vec<Warning>, Vec<String>)],
        ok_label: &str,
        danger: bool,
        c: Confirm,
    ) {
        let (mut go, mut cancel) = (false, false);
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.label(intro);
                for (text, warnings, notes) in rows {
                    ui.add_space(4.0);
                    ui.label(RichText::new(text));
                    warning_lines(ui, warnings);
                    for n in notes {
                        ui.add(egui::Label::new(RichText::new(format!("⚠ {n}")).size(12.5).color(WARN)).wrap());
                    }
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(if danger { danger_button(ok_label) } else { go_button(ok_label) }).clicked() {
                        go = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            });
        if go || cancel {
            self.confirm = None;
        }
        if !go {
            return;
        }
        match c {
            Confirm::Start { slot: None, monitor } => {
                self.start(ctx);
                if monitor && self.running {
                    self.tab = Tab::Monitor;
                }
            }
            Confirm::Start { slot: Some(i), .. } => self.start_slot(ctx, i),
            Confirm::Send { slots } => self.do_send(&slots),
            Confirm::Delete(i) => {
                if i < self.lib.programs.len() {
                    self.lib_delete(i);
                    self.selected = if self.lib.programs.is_empty() { None } else { Some(i.min(self.lib.programs.len() - 1)) };
                    self.save_lib(ctx);
                }
            }
        }
    }

    // ---------- top bar ----------
    fn top_bar(&mut self, ctx: &egui::Context) {
        let mut bt_changed = false;
        egui::TopBottomPanel::top("top")
            .exact_height(56.0)
            .show_separator_line(false)
            .frame(egui::Frame::NONE.fill(BG).inner_margin(egui::Margin::symmetric(24, 0)))
            .show(ctx, |ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 28.0;
                    ui.label(RichText::new(crate::SHORT_NAME).font(semibold(15.0)));
                    for (t, name) in [(Tab::Monitor, "Monitor"), (Tab::Programs, "Programs"), (Tab::Database, "Community"), (Tab::Charger, "Charger")] {
                        if tab_button(ui, name, self.tab == t).clicked() {
                            if t == Tab::Monitor && self.tab == Tab::Monitor {
                                self.detail = None;
                            }
                            self.tab = t;
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let demo = self.real.is_some();
                        let (dot, txt) = if demo {
                            (ONLINE, "Demo charger")
                        } else if self.flash.as_ref().map_or(false, |f| matches!(f.stage, FlashStage::Busy(..))) {
                            (WARN, "Updating firmware…")
                        } else if self.fw_update {
                            (WARN, "Released for firmware update")
                        } else if self.connected {
                            (ONLINE, "Connected via USB")
                        } else if self.ble.is_some() {
                            (ONLINE, "Connected via Bluetooth")
                        } else if self.bt_on {
                            (WARN, "Searching via USB and Bluetooth…")
                        } else {
                            (WRONG_FG, "No charger")
                        };
                        // In a narrow window the name of the GitHub account goes first, then the
                        // status text (the dot keeps it as a tooltip).
                        let room = ui.available_width();
                        let tw = |t: &str, size: f32| ui.fonts(|f| f.layout_no_wrap(t.to_owned(), egui::FontId::proportional(size), TEXT).size().x);
                        let sp = ui.spacing();
                        let mut need = sp.icon_width + sp.icon_spacing + tw("Bluetooth", 12.0) + 8.0 + 4.0 + 8.0 + 8.0;
                        if self.running {
                            need += 12.0 + tw("■ Stop all", 14.0) + 2.0 * sp.button_padding.x + 8.0 + tw("Running", 13.0) + 8.0;
                        }
                        let status_w = tw(txt, 13.0) + 8.0;
                        let mut show_name = self.tab == Tab::Database;
                        if self.tab == Tab::Database {
                            need += 16.0 + self.db_account_width(ui, false);
                            show_name = need + status_w + self.db_account_width(ui, true) - self.db_account_width(ui, false) <= room;
                            if show_name {
                                need += self.db_account_width(ui, true) - self.db_account_width(ui, false);
                            }
                        }
                        let show_status = need + status_w <= room;
                        bt_changed = ui
                            .add_enabled(!demo, egui::Checkbox::new(&mut self.bt_on, RichText::new("Bluetooth").size(12.0).color(MUTED)))
                            .on_hover_text("Look for the charger via Bluetooth when there is no USB cable (automatically at start-up while this is ticked). Over Bluetooth you can watch, send programs and start.")
                            .changed();
                        ui.add_space(4.0);
                        if show_status {
                            let r = ui.label(RichText::new(txt).size(13.0).color(MUTED));
                            if let Some(n) = &self.ble {
                                r.on_hover_text(format!("Bluetooth: {n}"));
                            }
                        }
                        let (r, resp) = ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
                        ui.painter().circle_filled(r.center(), 4.0, dot);
                        if !show_status {
                            resp.on_hover_text(match &self.ble {
                                Some(n) => format!("{txt} ({n})"),
                                None => txt.to_string(),
                            });
                        }
                        if self.running {
                            ui.add_space(12.0);
                            if link(ui, "■ Stop all", WRONG_FG).on_hover_text("Stop every slot").clicked() {
                                self.stop(ctx);
                            }
                            ui.label(RichText::new("Running").size(13.0).color(ACCENT));
                        }
                        if self.tab == Tab::Database {
                            ui.add_space(16.0);
                            self.db_account_ui(ui, ctx, show_name);
                        }
                    });
                });
            });
        if !bt_changed {
            return;
        }
        crate::library::set_auto_bluetooth(self.bt_on);
        self.app_settings.auto_bluetooth = self.bt_on;
        #[cfg(all(target_os = "macos", not(feature = "appstore")))]
        if self.bt_on && !crate::macapp::in_bundle() {
            // macOS kills a bare program on its first Bluetooth call: reopen as an app.
            let mut args = vec!["--bluetooth"];
            if self.tab == Tab::Programs {
                args.push("--programs");
            }
            if self.tab == Tab::Database {
                args.push("--database");
            }
            match crate::macapp::relaunch_as_app(&args) {
                Ok(()) => {
                    self.say(ctx, "Bluetooth needs permission from macOS – the app reopens");
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Err(e) => {
                    self.bt_on = false;
                    self.say(ctx, format!("Starting Bluetooth failed: {e}"));
                }
            }
            return;
        }
        self.send(Cmd::Bluetooth(self.bt_on));
    }

    // ---------- charger ----------
    fn charger(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let ble = self.ble.is_some();
        egui::ScrollArea::vertical().id_salt("chgscroll").auto_shrink([false, false]).show(ui, |ui| {
            ui.columns(2, |cols| {
                let ui = &mut cols[0];
                card(ui, |ui| self.settings_card(ui, ble));
                ui.add_space(8.0);
                card(ui, |ui| self.firmware_card(ui, &ctx));
                ui.add_space(8.0);
                card(ui, |ui| {
                    ui.label(RichText::new("Maintenance").font(semibold(16.0)));
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Factory reset puts every setting and slot program back to the factory values. Calibration reset removes your own voltage/current calibration.")
                            .color(MUTED),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let tip = "Needs a Bluetooth connection";
                        if ui.add_enabled(ble, egui::Button::new("Factory reset…").min_size(Vec2::new(150.0, 28.0))).on_disabled_hover_text(tip).clicked() {
                            self.confirm_reset = Some(0);
                        }
                        if ui.add_enabled(ble, egui::Button::new("Calibration reset…").min_size(Vec2::new(150.0, 28.0))).on_disabled_hover_text(tip).clicked() {
                            self.confirm_reset = Some(1);
                        }
                    });
                });

                let ui = &mut cols[1];
                card(ui, |ui| self.safety_card(ui));
                ui.add_space(8.0);
                card(ui, |ui| {
                    ui.label(RichText::new("Error messages").font(semibold(16.0)));
                    ui.add_space(6.0);
                    egui::Grid::new("errors").num_columns(2).spacing([12.0, 6.0]).striped(true).show(ui, |ui| {
                        for (name, help) in protocol::ERRORS.iter().zip(protocol::ERROR_HELP.iter()) {
                            ui.label(RichText::new(*name).color(C_TEMP));
                            ui.add(egui::Label::new(RichText::new(*help).color(MUTED)).wrap());
                            ui.end_row();
                        }
                    });
                });
                ui.add_space(8.0);
                card(ui, |ui| {
                    ui.label(RichText::new("Battery voltages (V)").font(semibold(16.0)));
                    ui.add_space(6.0);
                    egui::Grid::new("volts").striped(true).spacing([14.0, 4.0]).show(ui, |ui| {
                        for (r, row) in VOLT_TABLE.iter().enumerate() {
                            for (k, cell) in row.iter().enumerate() {
                                let t = RichText::new(*cell);
                                if r == 0 || k == 0 {
                                    ui.label(if r == 0 { t.strong() } else { t.color(MUTED) });
                                } else {
                                    value(ui, cell, egui::FontId::proportional(14.0), TEXT, 0.0, false, egui::Sense::hover());
                                }
                            }
                            ui.end_row();
                        }
                    });
                });
                ui.add_space(8.0);
                card(ui, |ui| {
                    ui.label(RichText::new("Only on the charger itself").font(semibold(16.0)));
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("The charger does not share these settings over USB or Bluetooth; set them in its SETUP menu:")
                            .color(MUTED),
                    );
                    ui.add_space(4.0);
                    for t in ONLY_ON_CHARGER {
                        ui.label(format!("•  {t}"));
                    }
                });
            });
        });

        // Confirmation for the resets.
        if let Some(which) = self.confirm_reset {
            let (title, text) = if which == 0 {
                ("Factory reset", "Put every setting and all slot programs of the charger back to the factory values?")
            } else {
                ("Calibration reset", "Remove the voltage and current calibration and go back to the factory calibration?")
            };
            let mut close = false;
            egui::Window::new(title)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(&ctx, |ui| {
                    ui.label(text);
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.add(danger_button("Reset")).clicked() {
                            self.send(if which == 0 { Cmd::FactoryReset } else { Cmd::CalibrationReset });
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
            if close {
                self.confirm_reset = None;
            }
        }
    }

    fn safety_card(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Safety").font(semibold(16.0)));
        ui.add_space(6.0);
        let s = &mut self.app_settings.safety;
        let mut changed = false;
        let field_w = (ui.available_width() - 150.0 - 12.0).max(160.0);
        ui.spacing_mut().slider_width = field_w - 92.0 - ui.spacing().item_spacing.x;
        egui::Grid::new("safety").num_columns(2).spacing([12.0, 8.0]).min_col_width(150.0).show(ui, |ui| {
            ui.label(RichText::new("Alarm temperature").color(MUTED))
                .on_hover_text("A running slot raises an alarm above this temperature, and programs with a higher cut temperature get a warning");
            changed |= ui.add(egui::Slider::new(&mut s.alarm_temp_c, 40..=70).suffix(" °C")).changed();
            ui.end_row();
            ui.label(RichText::new("Maximum charge rate").color(MUTED))
                .on_hover_text("Programs with a charge or discharge current above this many C of the capacity get a warning");
            changed |= ui.add(egui::Slider::new(&mut s.max_c_rate, 0.5..=3.0).step_by(0.1).fixed_decimals(1).suffix(" C")).changed();
            ui.end_row();
        });
        ui.add_space(4.0);
        changed |= ui.checkbox(&mut s.auto_stop, "Stop all slots automatically on a temperature or voltage alarm").changed();
        ui.label(
            RichText::new("This stops all four slots, not just the one with the alarm. It only works while this Mac is awake and connected to the charger.")
                .small()
                .color(MUTED),
        );
        if changed {
            s.clamp();
            self.app_settings.save();
        }
    }

    fn check_firmware(&mut self, ctx: &egui::Context) {
        if self.connected || self.ble.is_some() {
            self.send(Cmd::ReadVersion);
        }
        // The App Store build only reads the version from the charger: no request to skyrc.com.
        #[cfg(not(feature = "appstore"))]
        {
            let (tx, rx) = channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(crate::firmware::fetch_latest());
                ctx.request_repaint();
            });
            self.fw_rx = Some(rx);
            self.fw_error = None;
        }
        #[cfg(feature = "appstore")]
        let _ = ctx;
    }

    fn firmware_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        use crate::firmware::open_url;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Device & firmware").font(semibold(16.0)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let busy = self.fw_rx.is_some();
                #[cfg(not(feature = "appstore"))]
                let txt = if busy { "Checking…" } else { "⟲ Check firmware" };
                #[cfg(feature = "appstore")]
                let txt = "⟲ Read version";
                if ui
                    .add_enabled(!busy, egui::Button::new(txt))
                    .on_hover_text(if cfg!(feature = "appstore") {
                        "Reads the firmware and hardware version from the charger"
                    } else {
                        "Reads the version from the charger and the newest version from skyrc.com"
                    })
                    .clicked()
                {
                    self.check_firmware(ctx);
                }
            });
        });
        ui.add_space(6.0);
        let conn = if let Some(n) = &self.ble {
            format!("Bluetooth ({n})")
        } else if self.connected {
            "USB".to_string()
        } else {
            "Not connected".to_string()
        };
        let (fw, hw) = self.version.clone().unwrap_or(("—".into(), "—".into()));
        #[cfg(not(feature = "appstore"))]
        let latest = self.fw_latest.clone();
        #[cfg(not(feature = "appstore"))]
        let latest = &latest;
        #[cfg(not(feature = "appstore"))]
        let src = if latest.online { "skyrc.com" } else { "known on 7 Dec 2026" };
        #[allow(unused_mut)]
        let mut rows = vec![
            ("Connection", conn),
            ("Firmware in charger", if fw == "—" { fw.clone() } else { format!("V{fw}") }),
            ("Hardware version", hw),
        ];
        #[cfg(not(feature = "appstore"))]
        rows.push(("Newest firmware", format!("V{}  ({src})", latest.version)));
        egui::Grid::new("device").num_columns(2).spacing([12.0, 6.0]).min_col_width(150.0).show(ui, |ui| {
            for (k, v) in rows {
                ui.label(RichText::new(k).color(MUTED));
                ui.label(RichText::new(v));
                ui.end_row();
            }
        });
        ui.add_space(6.0);
        #[cfg(not(feature = "appstore"))]
        self.firmware_update_ui(ui, &fw, latest);
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let button = |t: &str| egui::Button::new(t).wrap_mode(egui::TextWrapMode::Extend);
            if ui.add(button("SkyRC page")).on_hover_text(crate::firmware::PAGE).clicked() {
                open_url(crate::firmware::PAGE);
            }
        });
    }

    /// Update notice and the "Update firmware…" button (not in the App Store build).
    #[cfg(not(feature = "appstore"))]
    fn firmware_update_ui(&mut self, ui: &mut egui::Ui, fw: &str, latest: &crate::firmware::Latest) {
        use crate::firmware::{hundredths, MIN_FOR_SETTINGS};
        if let Some(e) = &self.fw_error {
            ui.label(RichText::new(format!("{e} – showing the last known version.")).color(MUTED));
        }
        let have = self.version.as_ref().and_then(|(f, _)| hundredths(f));
        let newest = hundredths(&latest.version);
        match (have, newest) {
            (None, _) => {
                ui.label(RichText::new("Connect the charger and click Check firmware to read its version.").color(MUTED));
            }
            (Some(h), Some(n)) if h >= n => {
                ui.label(RichText::new("✔ The charger's firmware is up to date.").color(C_CAP).strong());
            }
            (Some(_), _) => {
                let ours = crate::firmware::verified(&latest.version);
                ui.label(RichText::new(format!("⬆ Update available: V{}", latest.version)).color(ACCENT).strong());
                ui.label(
                    RichText::new(if ours {
                        "This app can install it over USB: the file comes from skyrc.com and is checked before anything is sent. \
                         SkyRC's own MC3000 Firmware Update tool works too, but cannot reach the charger while this app is connected \
                         to it: quit this app first."
                    } else {
                        "Update with SkyRC's own MC3000 Firmware Update tool over USB (this version is not verified for this app yet). \
                         That tool (see the SkyRC page) cannot reach the charger while this app is connected to it: quit this app first."
                    })
                    .color(MUTED),
                );
                if have.map_or(false, |h| h < hundredths(MIN_FOR_SETTINGS).unwrap_or(0)) {
                    ui.label(RichText::new(format!("Below V{MIN_FOR_SETTINGS} the charger settings over Bluetooth may not work.")).color(C_TEMP));
                }
            }
        }
        // Also when up to date: to go back to an older version or to reinstall.
        let versions = crate::firmware::verified_versions();
        if let (Some(h), Some(&best), None) = (have, versions.first(), &self.flash) {
            if self.connected {
                let newer = hundredths(best).map_or(false, |b| b > h);
                if ui.horizontal(|ui| ui.add(if newer { go_button("Update firmware…") } else { egui::Button::new("Update firmware…") }).clicked()).inner {
                    self.flash = Some(FlashUpdate { from: fw.to_string(), to: best.to_string(), image: None, download: None, stage: FlashStage::Confirm });
                }
            } else if self.ble.is_some() {
                ui.label(RichText::new("Connect the USB cable to update the firmware.").color(MUTED));
            }
        }
    }

    fn settings_card(&mut self, ui: &mut egui::Ui, ble: bool) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Charger settings").font(semibold(16.0)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let changed = self.settings.as_ref().map_or(false, |s| *s != self.settings_edit);
                if ui.add_enabled(ble && changed, egui::Button::new("Save to charger")).clicked() {
                    self.send(Cmd::WriteSettings(self.settings_edit.clone()));
                }
                if ui.add_enabled(ble, egui::Button::new("⟲ Read")).clicked() {
                    self.send(Cmd::ReadSettings);
                }
            });
        });
        ui.add_space(6.0);
        if !ble {
            ui.label(
                RichText::new("Connect via Bluetooth (the Bluetooth switch at the top) to read and change these settings. Over USB the charger does not share them.")
                    .color(ACCENT),
            );
            ui.add_space(6.0);
        } else if self.settings.is_none() {
            ui.label(RichText::new("Reading the settings from the charger…").color(MUTED));
            ui.add_space(6.0);
        }
        let s = &mut self.settings_edit;
        let field_w = (ui.available_width() - 150.0 - 12.0).max(160.0);
        ui.add_enabled_ui(ble && self.settings.is_some(), |ui| {
            egui::Grid::new("settings").num_columns(2).spacing([12.0, 8.0]).min_col_width(150.0).show(ui, |ui| {
                let label = |ui: &mut egui::Ui, t: &str, help: &str| {
                    ui.label(RichText::new(t).color(MUTED)).on_hover_text(help);
                };
                label(ui, "Temperature unit", "Unit the charger shows temperatures in");
                egui::ComboBox::from_id_salt("tunit")
                    .width(field_w)
                    .selected_text(if s.fahrenheit { "°F" } else { "°C" })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut s.fahrenheit, false, "°C");
                        ui.selectable_value(&mut s.fahrenheit, true, "°F");
                    });
                ui.end_row();

                label(ui, "System beep", "Beep when a program ends or an error happens");
                let t = if s.system_beep { "On" } else { "Off" };
                ui.checkbox(&mut s.system_beep, t);
                ui.end_row();

                label(ui, "Backlight", "How long the screen light stays on after a key press");
                egui::ComboBox::from_id_salt("backlight")
                    .width(field_w)
                    .selected_text(protocol::BACKLIGHT[s.backlight.min(5) as usize])
                    .show_ui(ui, |ui| {
                        for (k, n) in protocol::BACKLIGHT.iter().enumerate() {
                            ui.selectable_value(&mut s.backlight, k as u8, *n);
                        }
                    });
                ui.end_row();

                label(ui, "Screensaver", "Switch the screen to the screensaver when idle");
                let t = if s.screensaver { "On" } else { "Off" };
                ui.checkbox(&mut s.screensaver, t);
                ui.end_row();

                label(ui, "Cooling fan", "Auto, always off, always on, or on above a temperature");
                let names = if s.fahrenheit { &protocol::FAN_F } else { &protocol::FAN_C };
                egui::ComboBox::from_id_salt("fan")
                    .width(field_w)
                    .selected_text(names[s.fan.min(9) as usize])
                    .show_ui(ui, |ui| {
                        for (k, n) in names.iter().enumerate() {
                            ui.selectable_value(&mut s.fan, k as u8, *n);
                        }
                    });
                ui.end_row();

                label(ui, "Lowest input voltage", "The charger stops (INPUT LOW) when its supply drops below this");
                let mut v = s.input_min_mv as f32 / 1000.0;
                ui.spacing_mut().slider_width = field_w - 92.0 - ui.spacing().item_spacing.x;
                if ui.add(egui::Slider::new(&mut v, 10.0..=12.0).step_by(0.1).fixed_decimals(1).suffix(" V")).changed() {
                    s.input_min_mv = (v * 10.0).round() as u16 * 100;
                }
                ui.end_row();
            });
        });
    }

    // ---------- one slot in detail ----------
    fn slot_detail(&mut self, ui: &mut egui::Ui, i: usize) {
        let ctx = ui.ctx().clone();
        let ble = self.ble.is_some();
        if ctx.input(|inp| inp.key_pressed(egui::Key::Escape)) {
            self.detail = None;
            return;
        }
        let st = self.slots[i].status.clone().unwrap_or_default();
        let has_status = self.slots[i].status.is_some();
        let busy = st.state > 0 && st.state < 4;
        let has_cell = st.mv >= 200 || busy;
        let mut action: Option<bool> = None;

        // Header: back, slot switcher, state, start/stop.
        ui.horizontal(|ui| {
            if ui.button("‹ All slots").on_hover_text("Back to the four slots (Esc)").clicked() {
                self.detail = None;
            }
            ui.add_space(8.0);
            for k in 0..4 {
                let sel = k == i;
                let b = egui::Button::new(RichText::new(format!("{}", k + 1)).color(if sel { CHIP_ON_TEXT } else { TEXT }))
                    .fill(if sel { CHIP_ON } else { SELECTED })
                    .corner_radius(99)
                    .min_size(Vec2::new(30.0, 24.0));
                if ui.add(b).on_hover_text(format!("Slot {}", k + 1)).clicked() {
                    self.detail = Some(k);
                }
            }
            ui.add_space(12.0);
            ui.label(RichText::new(format!("Slot {}", i + 1)).font(semibold(22.0)));
            let state = if has_status { st.state_text() } else { "—".into() };
            let col = if st.is_error() { C_TEMP } else if st.state == 4 { C_CAP } else { MUTED };
            let r = ui.label(RichText::new(state).size(17.0).color(col).strong());
            if let Some(h) = st.error_help() {
                r.on_hover_text(h);
            }
            if has_cell {
                pill(ui, if busy { "busy" } else { "cell" }, CHIP_ON, CHIP_ON_TEXT);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let tip = if ble { "" } else { "Per-slot start/stop needs Bluetooth" };
                let stop = ui.add_enabled(ble && busy, egui::Button::new("■ Stop slot").min_size(Vec2::new(110.0, 28.0)));
                let stop = if tip.is_empty() { stop } else { stop.on_disabled_hover_text(tip) };
                if stop.clicked() {
                    action = Some(false);
                }
                let start = ui.add_enabled(ble && has_cell && !busy, egui::Button::new("▶ Start slot").min_size(Vec2::new(110.0, 28.0)));
                let start = if tip.is_empty() { start } else { start.on_disabled_hover_text(tip) };
                if start.clicked() {
                    action = Some(true);
                }
            });
        });
        ui.add_space(6.0);

        let left_w = 380.0_f32.min(ui.available_width() * 0.4);
        ui.horizontal_top(|ui| {
            // Left: numbers.
            ui.allocate_ui_with_layout(Vec2::new(left_w, ui.available_height()), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(left_w);
                egui::ScrollArea::vertical().id_salt("detail_left").auto_shrink([false, false]).show(ui, |ui| {
                    self.detail_numbers(ui, i, &st, has_status);
                });
            });
            // Right: process and graphs.
            ui.vertical(|ui| {
                let w = ui.available_width();
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Process").font(semibold(16.0)));
                        ui.label(RichText::new("each charge, discharge and rest in this run").color(MUTED));
                    });
                    ui.add_space(4.0);
                    detail_phases(ui, &self.slots[i].history);
                });
                ui.add_space(6.0);
                let slot = &mut self.slots[i];
                let h = ui.available_height();
                let big = ((h - 12.0) * 0.6).max(140.0);
                let small = (h - big - 12.0).max(90.0);
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Voltage and current").font(semibold(14.0)));
                        ui.checkbox(&mut slot.show[0], RichText::new("Voltage").color(C_VOLT));
                        ui.checkbox(&mut slot.show[1], RichText::new("Current").color(C_CUR));
                        ui.add(egui::Label::new(RichText::new("   background: green = charge, blue = discharge, grey = rest").small().color(MUTED)).truncate());
                    });
                    draw_plot(ui, &slot.history, [slot.show[0], slot.show[1], false, false], Vec2::new(w - 24.0, big - 40.0), true);
                });
                ui.add_space(6.0);
                ui.columns(2, |cols| {
                    for (c, (title, col, show)) in [
                        ("Capacity (mAh)", C_CAP, [false, false, true, false]),
                        ("Battery temperature (°C)", C_TEMP, [false, false, false, true]),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let ui = &mut cols[c];
                        card(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.label(RichText::new(title).strong().color(col));
                                let pw = ui.available_width();
                                draw_plot(ui, &slot.history, show, Vec2::new(pw, small - 52.0), true);
                            });
                        });
                    }
                });
            });
        });

        match action {
            Some(true) => self.request_start(&ctx, Some(i), false),
            Some(false) => self.stop_slot(&ctx, i),
            None => {}
        }
    }

    fn detail_numbers(&self, ui: &mut egui::Ui, i: usize, st: &Status, has_status: bool) {
        let slot = &self.slots[i];
        // Name on the left, value against the right edge (tabular digits: live values stay put).
        let row = |ui: &mut egui::Ui, k: &str, v: String, c: Color32, help: &str| value_row(ui, k, &v, 15.0, c, help);
        let dash = |s: String| if has_status { s } else { "—".to_string() };
        card(ui, |ui| {
            ui.label(RichText::new("Live").font(semibold(16.0)));
            ui.add_space(2.0);
            value(ui, &dash(format!("{:.3} V", st.mv as f32 / 1000.0)), semibold(34.0), C_VOLT, 0.0, false, egui::Sense::hover());
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 5.0;
                row(ui, "Current", dash(format!("{:.3} A", st.ma as f32 / 1000.0)), C_CUR, "The current the slot is charging or discharging with");
                row(ui, "Power", dash(format!("{:.2} W", st.mv as f32 * st.ma as f32 / 1e6)), TEXT, "Voltage × current");
                row(ui, "Capacity", dash(format!("{:.1} mAh", st.mah_tenths as f32 / 10.0)), C_CAP, "Charged or discharged in the present step, as the charger counts it");
                row(ui, "Energy", format!("{:.3} Wh", slot.energy_wh), TEXT, "Energy moved since the start (measured by this app)");
                row(ui, "Battery temperature", dash(format!("{:.1} °C", st.temp_tenths as f32 / 10.0)), C_TEMP, "From the slot's temperature sensor");
                let ir = if st.ir_mohm > 0 { format!("{} mΩ", st.ir_mohm) } else { "—".into() };
                row(ui, "Internal resistance", ir, TEXT, "Measured by the charger at the start of a charge (Bluetooth only)");
                let t = st.seconds;
                row(ui, "Routine time", dash(format!("{:02}:{:02}:{:02}", t / 3600, t % 3600 / 60, t % 60)), TEXT, "Time since the start of the present step");
                let cyc = match &slot.program {
                    Some(p) if p.mode == MODE_CYCLE => format!("{} of {}", st.count.max(1), p.cycle_count),
                    _ => if st.count > 0 { st.count.to_string() } else { "—".into() },
                };
                row(ui, "Cycle", cyc, TEXT, "Which cycle is running (Cycle mode)");
                row(ui, "Battery type (charger)", dash(TYPE_NAMES[st.batt_type.min(protocol::MAX_TYPE) as usize].to_string()), TEXT, "The type set for this slot on the charger");
            });
        });
        ui.add_space(6.0);

        let h = &slot.history;
        card(ui, |ui| {
            ui.label(RichText::new("This run").font(semibold(16.0)));
            ui.add_space(2.0);
            if h.is_empty() {
                ui.label(RichText::new("No readings yet. They are collected while the slot is busy.").color(MUTED));
                return;
            }
            let (mut vmin, mut vmax, mut tmax, mut imax) = (f32::MAX, f32::MIN, f32::MIN, 0.0f32);
            let (mut chg, mut dchg) = (0.0f32, 0.0f32);
            for (k, s) in h.iter().enumerate() {
                vmin = vmin.min(s.mv);
                vmax = vmax.max(s.mv);
                tmax = tmax.max(s.temp);
                imax = imax.max(s.ma);
                // The charger's mAh counter restarts each step: take each step's last value.
                let last_of_step = h.get(k + 1).map_or(true, |n| n.state != s.state || n.mah < s.mah);
                if last_of_step {
                    match s.state {
                        1 => chg += s.mah,
                        2 => dchg += s.mah,
                        _ => {}
                    }
                }
            }
            let dur = h.last().unwrap().t as u32;
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 5.0;
                row(ui, "Running for", format!("{:02}:{:02}:{:02}", dur / 3600, dur % 3600 / 60, dur % 60), TEXT, "Since the first reading of this run");
                row(ui, "Charged in", format!("{chg:.0} mAh"), C_CAP, "Sum of all charge steps");
                row(ui, "Discharged out", format!("{dchg:.0} mAh"), C_CAP, "Sum of all discharge steps: the measured capacity");
                row(ui, "Lowest voltage", format!("{:.3} V", vmin / 1000.0), C_VOLT, "");
                row(ui, "Highest voltage", format!("{:.3} V", vmax / 1000.0), C_VOLT, "");
                row(ui, "Average voltage", format!("{:.3} V", slot.v_sum / h.len() as f64), C_VOLT, "");
                row(ui, "Highest current", format!("{:.3} A", imax / 1000.0), C_CUR, "");
                row(ui, "Highest temperature", format!("{tmax:.1} °C"), C_TEMP, "");
                row(ui, "Readings", h.len().to_string(), MUTED, "One reading per second");
            });
        });
        ui.add_space(6.0);

        card(ui, |ui| {
            ui.label(RichText::new("Program in this slot").font(semibold(16.0)));
            ui.add_space(2.0);
            match &slot.program {
                Some(p) => {
                    ui.scope(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        for (k, v) in program_rows(p) {
                            value_row(ui, k, &v, 14.0, TEXT, "");
                        }
                    });
                    if slot.unsent {
                        ui.label(RichText::new("Not sent to the charger yet").color(WARN));
                    }
                }
                None => {
                    ui.label(RichText::new("Not known: read it over USB, or send a program from the Programs tab.").color(MUTED));
                }
            }
        });
        if !(st.state > 0 && st.state < 4) {
            if let Some((guess, _)) = protocol::guess_cell(st.mv) {
                ui.add_space(6.0);
                card(ui, |ui| {
                    ui.label(RichText::new("Cell").font(semibold(16.0)));
                    ui.label(format!("Looks like: {guess}"));
                    ui.label(RichText::new("A guess from the resting voltage; the MC3000 cannot measure the chemistry.").small().color(MUTED));
                });
            }
        }
    }

    // ---------- monitor ----------
    fn monitor(&mut self, ui: &mut egui::Ui) {
        if let Some(i) = self.detail {
            self.slot_detail(ui, i.min(3));
            return;
        }
        let avail = ui.available_size();
        let gap = ui.spacing().item_spacing;
        // Four slots side by side, like the charger itself; the start button below them.
        // While running the button is one line ("Stop all slots").
        let lines = if self.running { 1 } else { self.start_lines().len().max(1) };
        let start_h = 30.0 + 19.0 * lines as f32;
        let w = ((avail.x - gap.x * 3.0) / 4.0).floor();
        let h = (avail.y - start_h - 12.0 - gap.y).floor();
        ui.horizontal(|ui| {
            for i in 0..4 {
                ui.allocate_ui_with_layout(
                    Vec2::new(w, h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| self.slot_panel(ui, i, Vec2::new(w, h)),
                );
            }
        });
        ui.add_space(6.0);
        let mut try_demo = false;
        ui.horizontal_top(|ui| {
            ui.add_space(2.0);
            ui.vertical(|ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("Save readings as CSV…").clicked() {
                        self.export_csv(ui.ctx());
                    }
                    if ui.button("Clear graphs").clicked() {
                        for s in &mut self.slots {
                            s.history.clear();
                            s.energy_wh = 0.0;
                            s.v_sum = 0.0;
                        }
                    }
                    ui.checkbox(&mut self.show_log, "Connection log");
                    if self.real.is_none() && !self.can_send() && link(ui, "Try the demo", MUTED).on_hover_text("Show the app with a simulated charger").clicked() {
                        try_demo = true;
                    }
                });
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                self.start_button(ui, 300.0, false);
            });
        });
        if try_demo {
            self.enter_demo(&ui.ctx().clone());
        }
    }

    fn slot_panel(&mut self, ui: &mut egui::Ui, i: usize, size: Vec2) {
        let ble = self.ble.is_some();
        let usb = self.connected;
        let (prog_title, prog_line) = self.slot_program_text(i, false);
        let unsent = self.slots[i].unsent;
        let slot = &mut self.slots[i];
        // A cell is in the slot when the charger measures a voltage (empty slots read 0 V)
        // or the slot is busy.
        let has_cell = slot.status.as_ref().map_or(false, |st| st.mv >= 200 || (st.state > 0 && st.state < 128));
        let busy = slot.status.as_ref().map_or(false, |st| st.state > 0 && st.state < 4);
        // No borders: the tint says it (alarm red, a cell lighter, empty the card colour).
        let fill = if self.alarms.has(i) {
            WRONG_BG
        } else if has_cell {
            FIELD
        } else {
            SURFACE
        };
        let mut action: Option<bool> = None; // Some(true) = start, Some(false) = stop
        let mut open_detail = false;
        egui::Frame::NONE
            .fill(fill)
            .corner_radius(12.0)
            .inner_margin(10.0)
            .show(ui, |ui| {
                let inner = size - Vec2::splat(20.0);
                ui.set_min_size(inner);
                ui.set_max_size(inner);
                let st = slot.status.clone().unwrap_or_default();
                ui.horizontal(|ui| {
                    ui.set_min_height(20.0); // the title's height: everything centred on it
                    let title = format!("Slot {}", i + 1);
                    let state = if slot.status.is_some() { st.state_text() } else { "—".into() };
                    let col = if st.is_error() {
                        C_TEMP
                    } else if st.state == 4 {
                        C_CAP
                    } else {
                        MUTED
                    };
                    // Right first, so a narrow slot shortens the state instead of overlapping;
                    // the "cell" pill goes first (the tint shows it too).
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Details ›").on_hover_text("All details of this slot").clicked() {
                            open_detail = true;
                        }
                        let tw = |t: &str, font: egui::FontId| ui.fonts(|f| f.layout_no_wrap(t.to_owned(), font, TEXT).size().x);
                        let left = tw(&title, semibold(16.0)) + tw(&state, egui::FontId::proportional(14.0)) + 2.0 * ui.spacing().item_spacing.x;
                        let pill_w = tw("cell", egui::FontId::proportional(12.0)) + 20.0;
                        if has_cell && ui.available_width() >= left + pill_w {
                            pill(ui, "cell", CHIP_ON, CHIP_ON_TEXT);
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.label(RichText::new(title).font(semibold(16.0)));
                            let r = ui.add(egui::Label::new(RichText::new(state).color(col).strong()).truncate());
                            if let Some(help) = st.error_help() {
                                r.on_hover_text(help);
                            }
                            if st.count > 0 && slot.program.as_ref().map_or(false, |p| p.mode == MODE_CYCLE) {
                                ui.add(egui::Label::new(format!("cycle {}", st.count)).truncate());
                            }
                        });
                    });
                });
                ui.horizontal(|ui| {
                    if unsent {
                        pill(ui, "not sent", SURFACE, WARN).on_hover_text("This program is not in the charger yet");
                    }
                    ui.add(egui::Label::new(RichText::new(prog_title).strong().size(14.0)).truncate());
                });
                ui.add(egui::Label::new(RichText::new(prog_line).color(MUTED).size(12.0)).truncate());
                ui.add_space(4.0);
                // Values with tabular digits in fixed columns: a changing digit moves nothing.
                let col_w = ((inner.x - 14.0) / 2.0).floor();
                let v = |ui: &mut egui::Ui, on: &mut bool, c: Color32, txt: String, font: egui::FontId, w: f32| {
                    let r = value(ui, &txt, font, if *on { c } else { DASH_ADD }, w, false, egui::Sense::click());
                    if r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Click to show or hide this line").clicked() {
                        *on = !*on;
                    }
                };
                v(ui, &mut slot.show[0], C_VOLT, format!("{:.3} V", st.mv as f32 / 1000.0), semibold(26.0), 0.0);
                let n = slot.history.len().max(1) as f64;
                let body = egui::FontId::proportional(14.0);
                let small = |ui: &mut egui::Ui, t: String, tip: &str| {
                    value(ui, &t, egui::FontId::proportional(13.0), MUTED, col_w, false, egui::Sense::hover()).on_hover_text(tip);
                };
                egui::Grid::new(("vals", i)).num_columns(2).spacing([14.0, 2.0]).min_col_width(col_w).show(ui, |ui| {
                    v(ui, &mut slot.show[1], C_CUR, format!("{:.2} A", st.ma as f32 / 1000.0), body.clone(), col_w);
                    v(ui, &mut slot.show[2], C_CAP, format!("{:.1} mAh", st.mah_tenths as f32 / 10.0), body.clone(), col_w);
                    ui.end_row();
                    v(ui, &mut slot.show[3], C_TEMP, format!("{:.1} °C", st.temp_tenths as f32 / 10.0), body.clone(), col_w);
                    let t = format!("{:02}:{:02}:{:02}", st.seconds / 3600, st.seconds % 3600 / 60, st.seconds % 60);
                    value(ui, &t, body.clone(), TEXT, col_w, false, egui::Sense::hover())
                        .on_hover_text("Routine time: since the start of the present charge, discharge or rest");
                    ui.end_row();
                    small(ui, format!("{:.2} W", st.mv as f32 * st.ma as f32 / 1e6), "Power: voltage × current");
                    small(ui, format!("{:.2} Wh", slot.energy_wh), "Energy moved since the start (measured by this app)");
                    ui.end_row();
                    let ir = if st.ir_mohm > 0 { format!("{} mΩ", st.ir_mohm) } else { "— mΩ".into() };
                    small(ui, ir, "Internal resistance of the battery, measured by the charger at the start (Bluetooth)");
                    let avg = if slot.history.is_empty() { "avg —".to_string() } else { format!("avg {:.3} V", slot.v_sum / n) };
                    small(ui, avg, "Average voltage since the start");
                    ui.end_row();
                });
                ui.add_space(4.0);
                // The slot button of the charger: start or stop this slot only.
                ui.horizontal(|ui| {
                    let w = ((ui.available_width() - ui.spacing().item_spacing.x) / 2.0).floor();
                    ui.spacing_mut().button_padding.x = 6.0;
                    let tip = if ble { "" } else if usb { "Over USB the charger starts and stops all slots together; per slot needs Bluetooth" } else { "Not connected" };
                    let start = ui.add_enabled(ble && has_cell && !busy, egui::Button::new(RichText::new("▶ Start slot").size(13.0)).min_size(Vec2::new(w, 24.0)));
                    let start = if tip.is_empty() { start } else { start.on_disabled_hover_text(tip) };
                    if start.clicked() {
                        action = Some(true);
                    }
                    let stop = ui.add_enabled(ble && busy, egui::Button::new(RichText::new("■ Stop slot").size(13.0)).min_size(Vec2::new(w, 24.0)));
                    let stop = if tip.is_empty() { stop } else { stop.on_disabled_hover_text(tip) };
                    if stop.clicked() {
                        action = Some(false);
                    }
                });
                if usb && !ble {
                    ui.add(egui::Label::new(RichText::new("Per slot needs Bluetooth – over USB only all slots together").size(12.0).color(MUTED)).wrap());
                }
                ui.add_space(4.0);
                let plot_size = ui.available_size();
                if draw_plot(ui, &slot.history, slot.show, plot_size, false)
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Click for all details of this slot")
                    .clicked()
                {
                    open_detail = true;
                }
            });
        let ctx = ui.ctx().clone();
        if open_detail {
            self.detail = Some(i);
        }
        match action {
            Some(true) => self.request_start(&ctx, Some(i), false),
            Some(false) => self.stop_slot(&ctx, i),
            None => {}
        }
    }

    fn export_csv(&mut self, ctx: &egui::Context) {
        let dialog = rfd::AsyncFileDialog::new().set_file_name("mc3000-readings.csv").add_filter("CSV", &["csv"]);
        self.pick(ctx, dialog, PickMode::Save, Pick::Csv);
    }

    fn write_csv(&mut self, ctx: &egui::Context, path: PathBuf) {
        let mut out = String::from("Slot;Time (s);Voltage (V);Current (A);Capacity (mAh);Temp (C)\n");
        for (i, s) in self.slots.iter().enumerate() {
            for p in &s.history {
                out.push_str(&format!(
                    "{};{};{:.3};{:.3};{:.1};{:.1}\n",
                    i + 1,
                    p.t,
                    p.mv / 1000.0,
                    p.ma / 1000.0,
                    p.mah,
                    p.temp
                ));
            }
        }
        match std::fs::write(&path, out) {
            Ok(_) => self.say(ctx, "Readings saved"),
            Err(e) => self.say(ctx, format!("Saving failed: {e}")),
        }
    }

    // ---------- programs ----------
    /// Left column of the Programs tab: search, filter buttons, the library and the Claude reader.
    fn library_panel(&mut self, ctx: &egui::Context) {
        let w = if ctx.screen_rect().width() < 1100.0 { 250.0 } else { 290.0 };
        egui::SidePanel::left("library")
            .resizable(false)
            .exact_width(w)
            .show_separator_line(false)
            .frame(egui::Frame::NONE.fill(BG).inner_margin(egui::Margin { left: 24, right: 16, top: 16, bottom: 16 }))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Programs").font(semibold(16.0)));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if link(ui, "+ New", ACCENT).on_hover_text("Make a new program").clicked() {
                            let name = self.lib.unique_name("New program");
                            self.lib.programs.push(Saved { name, note: String::new(), program: Program::default(), origin: None, photos: Vec::new() });
                            self.selected = Some(self.lib.programs.len() - 1);
                            self.save_lib(ctx);
                        }
                    });
                });
                ui.add_space(6.0);
                // Filters: the battery types and the modes, each as far as the library has more
                // than one. A pill adds its word to the search (or takes it out again).
                let mut types: Vec<&'static str> = Vec::new();
                let mut modes: Vec<&'static str> = Vec::new();
                for s in &self.lib.programs {
                    if !types.contains(&s.program.type_name()) {
                        types.push(s.program.type_name());
                    }
                    if !modes.contains(&s.program.mode_name()) {
                        modes.push(s.program.mode_name());
                    }
                }
                let mut groups: Vec<(&str, Vec<(String, bool)>)> = [("Type", types), ("Mode", modes)]
                    .into_iter()
                    .map(|(label, row)| {
                        let row = if row.len() > 1 { row } else { Vec::new() };
                        let on = |t: &str| self.lib_filter.split_whitespace().any(|w| w.eq_ignore_ascii_case(t));
                        (label, row.into_iter().map(|t| (t.to_string(), on(t))).collect())
                    })
                    .collect();
                // The cell sizes the programs name (AA, AAA, 18650 …), in the order of the database.
                let named: Vec<Vec<&'static str>> = self.lib.programs.iter().map(lib_sizes).collect();
                let sizes: Vec<&'static str> = crate::celldb::SIZES.iter().copied().filter(|s| named.iter().any(|n| n.contains(s))).collect();
                if self.lib_size.map_or(false, |s| !sizes.contains(&s)) {
                    self.lib_size = None;
                }
                groups.push(("Size", sizes.iter().map(|s| (s.to_string(), self.lib_size == Some(*s))).collect()));
                let mut open = self.app_settings.programs_filters_open;
                let ev = search_and_filters(ui, &mut self.lib_filter, &["Search"], "Show all programs", &mut open, &groups);
                let without = |filter: &str, gone: &dyn Fn(&str) -> bool| filter.split_whitespace().filter(|w| !gone(w)).collect::<Vec<&str>>().join(" ");
                match ev {
                    Some(FilterEvent::Toggle(g, k)) if groups[g].0 == "Size" => {
                        self.lib_size = if groups[g].1[k].1 { None } else { Some(sizes[k]) };
                    }
                    Some(FilterEvent::Toggle(g, k)) => {
                        let (t, on) = &groups[g].1[k];
                        let mut f = without(&self.lib_filter, &|w| w.eq_ignore_ascii_case(t));
                        if !on {
                            f = if f.is_empty() { t.clone() } else { format!("{f} {t}") };
                        }
                        self.lib_filter = f;
                    }
                    Some(FilterEvent::Clear) => {
                        let all: Vec<&String> = groups.iter().filter(|(l, _)| *l != "Size").flat_map(|(_, items)| items.iter().map(|(t, _)| t)).collect();
                        self.lib_size = None;
                        self.lib_filter = without(&self.lib_filter, &|w| all.iter().any(|t| w.eq_ignore_ascii_case(t)));
                    }
                    Some(FilterEvent::OpenChanged) => {
                        self.app_settings.programs_filters_open = open;
                        self.app_settings.save();
                    }
                    None => {}
                }
                ui.add_space(8.0);

                // Below the list: the hint and the button for the cell reader (a window).
                egui::TopBottomPanel::bottom("lib_bottom")
                    .show_separator_line(false)
                    .frame(egui::Frame::NONE)
                    .show_inside(ui, |ui| {
                        ui.add_space(6.0);
                        ui.label(RichText::new("Right-click a program for more options").size(12.0).color(MUTED));
                        ui.add_space(8.0);
                        let b = egui::Button::new(RichText::new("Recognise a cell with Claude…").font(medium(14.0))).min_size(Vec2::new(ui.available_width(), 40.0));
                        if ui.add(b).on_hover_text("Claude reads the label on photos of a cell and suggests a program for it").clicked() {
                            self.rec_open();
                        }
                    });

                let words: Vec<String> = self.lib_filter.split_whitespace().map(|w| w.to_lowercase()).collect();
                let mut action: Option<LibAction> = None;
                let list_h = ui.available_height();
                egui::ScrollArea::vertical().id_salt("liblist").auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let n = self.lib.programs.len();
                    let mut shown = 0;
                    for i in 0..n {
                        if self.lib_size.map_or(false, |s| !named[i].contains(&s)) {
                            continue;
                        }
                        if !words.is_empty() {
                            let s = &self.lib.programs[i];
                            let hay = format!("{} {} {}", s.name, s.program.summary(), s.note).to_lowercase();
                            if !words.iter().all(|w| hay.contains(w)) {
                                continue;
                            }
                        }
                        shown += 1;
                        let by = self.community_by(&self.lib.programs[i]);
                        let r = library_row(ui, &self.lib.programs[i], self.selected == Some(i), by.as_deref());
                        if r.clicked() || r.secondary_clicked() {
                            self.selected = Some(i);
                        }
                        // Drag a program onto a slot (see `slot_row`).
                        r.dnd_set_drag_payload(DragProgram(i));
                        if r.dragged() {
                            if let Some(pos) = ctx.pointer_interact_pos() {
                                egui::Area::new(egui::Id::new("drag_program"))
                                    .order(egui::Order::Tooltip)
                                    .fixed_pos(pos + Vec2::new(12.0, 12.0))
                                    .interactable(false)
                                    .show(ctx, |ui| {
                                        egui::Frame::popup(ui.style()).show(ui, |ui| {
                                            ui.label(RichText::new(&self.lib.programs[i].name).strong());
                                        });
                                    });
                            }
                        }
                        r.context_menu(|ui| {
                            ui.set_min_width(170.0);
                            let tip = "Put this program in the slot and send it to the charger";
                            ui.menu_button("Send to", |ui| {
                                for k in 0..4 {
                                    if ui.button(format!("Slot {}", k + 1)).on_hover_text(tip).clicked() {
                                        action = Some(LibAction::SendTo(i, Some(k)));
                                        ui.close_menu();
                                    }
                                }
                                ui.separator();
                                if ui.button("All slots").on_hover_text(tip).clicked() {
                                    action = Some(LibAction::SendTo(i, None));
                                    ui.close_menu();
                                }
                            });
                            ui.separator();
                            if ui.button("Duplicate").clicked() {
                                action = Some(LibAction::Duplicate(i));
                                ui.close_menu();
                            }
                            if ui.add_enabled(i > 0, egui::Button::new("Move up")).clicked() {
                                action = Some(LibAction::Swap(i, i - 1));
                                ui.close_menu();
                            }
                            if ui.add_enabled(i + 1 < n, egui::Button::new("Move down")).clicked() {
                                action = Some(LibAction::Swap(i, i + 1));
                                ui.close_menu();
                            }
                            ui.separator();
                            let share = ui
                                .add_enabled(!self.lib.programs[i].unchecked(), egui::Button::new("Share to community database…"))
                                .on_hover_text("Share this program and its cell with the community database")
                                .on_disabled_hover_text("Mark it as checked first");
                            if share.clicked() {
                                action = Some(LibAction::Share(i));
                                ui.close_menu();
                            }
                            if self.lib.programs[i].unchecked() && ui.button("Mark as checked").clicked() {
                                action = Some(LibAction::MarkChecked(i));
                                ui.close_menu();
                            }
                            lib_file_items(ui, &mut action);
                            ui.separator();
                            if ui.button(RichText::new("Delete").color(C_TEMP)).clicked() {
                                action = Some(LibAction::Delete(i));
                                ui.close_menu();
                            }
                        });
                    }
                    if n > 0 && shown == 0 {
                        ui.add_space(8.0);
                        ui.vertical_centered(|ui| ui.label(RichText::new("No program matches the search").color(MUTED)));
                    }
                    if n == 0 {
                        ui.add_space(8.0);
                        ui.vertical_centered(|ui| ui.label(RichText::new("No programs yet – click + New").color(MUTED)));
                    }
                    // Right-click on the empty part below the programs: import / export.
                    // (Only this empty part, so a program's own menu is not covered.)
                    let used = ui.min_rect().height();
                    let rest = (list_h - used).max(24.0);
                    let (_, empty) = ui.allocate_exact_size(Vec2::new(ui.available_width(), rest), egui::Sense::click());
                    empty.context_menu(|ui| {
                        ui.set_min_width(170.0);
                        lib_file_items(ui, &mut action);
                    });
                });
                if let Some(a) = action {
                    self.lib_action(ctx, a);
                }
            });
    }

    /// Carries out an action on the library chosen in a menu or under the editor.
    fn lib_action(&mut self, ctx: &egui::Context, a: LibAction) {
        match a {
            LibAction::Duplicate(i) => {
                let mut c = self.lib.programs[i].clone();
                c.name = self.lib.unique_name(&format!("{} copy", c.name));
                self.lib.programs.insert(i + 1, c);
                self.selected = Some(i + 1);
                self.save_lib(ctx);
            }
            LibAction::Swap(a, b) => {
                self.lib.programs.swap(a, b);
                self.selected = Some(b);
                self.save_lib(ctx);
            }
            LibAction::Delete(i) => self.confirm = Some(Confirm::Delete(i)),
            LibAction::MarkChecked(i) => {
                if let Some(o) = self.lib.programs.get_mut(i).and_then(|s| s.origin.as_mut()) {
                    o.checked = true;
                }
                self.save_lib(ctx);
            }
            LibAction::Share(i) => self.share_open(ctx, i),
            LibAction::SendTo(i, slot) => {
                let slots: Vec<usize> = slot.map_or((0..4).collect(), |k| vec![k]);
                let program = self.lib.programs[i].program.clone();
                // A busy slot is skipped (with a message).
                let put: Vec<usize> = slots.into_iter().filter(|&k| self.put_in_slot(ctx, k, program.clone())).collect();
                if put.is_empty() {
                } else if self.can_send() {
                    self.request_send(put);
                } else {
                    self.say(ctx, "Put in the slot – it is sent when the charger is connected and you click Send or Start");
                }
            }
            LibAction::Import => self.pick(ctx, rfd::AsyncFileDialog::new().add_filter("Programs", &["json"]), PickMode::One, Pick::ImportLib),
            LibAction::Export => {
                let dialog = rfd::AsyncFileDialog::new().set_file_name("mc3000-programs.json").add_filter("Programs", &["json"]);
                self.pick(ctx, dialog, PickMode::Save, Pick::ExportLib);
            }
        }
    }

    fn import_lib(&mut self, ctx: &egui::Context, path: PathBuf) {
        let parsed = std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|s| serde_json::from_str::<Library>(&s).map_err(|e| e.to_string()));
        match parsed {
            Ok(l) => {
                let n = l.programs.len();
                for mut p in l.programs {
                    p.name = self.lib.unique_name(&p.name);
                    p.program.clamp();
                    self.lib.programs.push(p);
                }
                // Photos are not exported; a reference to a file that is not here is dropped.
                self.lib.prune_photos(&crate::library::photo_dir());
                self.save_lib(ctx);
                self.say(ctx, format!("{n} programs imported"));
            }
            Err(e) => self.say(ctx, format!("Import failed: {e}")),
        }
    }

    fn export_lib(&mut self, ctx: &egui::Context, path: PathBuf) {
        let r = serde_json::to_string_pretty(&self.lib.for_export()).map_err(|e| e.to_string()).and_then(|s| std::fs::write(path, s).map_err(|e| e.to_string()));
        match r {
            Ok(_) => self.say(ctx, "Programs exported"),
            Err(e) => self.say(ctx, format!("Export failed: {e}")),
        }
    }

    /// The middle of the Programs tab: the chosen program with its settings and photos, and
    /// its actions at the bottom.
    fn programs(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let Some(i) = self.selected.filter(|&i| i < self.lib.programs.len()) else {
            ui.label(RichText::new("Pick a program on the left or click + New.").color(MUTED));
            return;
        };
        let mut action: Option<LibAction> = None;
        egui::TopBottomPanel::bottom("edit_actions")
            .show_separator_line(false)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin { top: 12, bottom: 2, ..Default::default() }))
            .show_inside(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 20.0;
                    let unchecked = self.lib.programs[i].unchecked();
                    let share = ui
                        .add_enabled_ui(!unchecked, |ui| link(ui, "Share to community database", ACCENT))
                        .inner
                        .on_hover_text("Share this program and its cell with the community database")
                        .on_disabled_hover_text("Mark it as checked first");
                    if share.clicked() {
                        action = Some(LibAction::Share(i));
                    }
                    if link(ui, "Duplicate", MUTED).on_hover_text("Make a copy of this program in the library").clicked() {
                        action = Some(LibAction::Duplicate(i));
                    }
                    if link(ui, "Delete", MUTED).on_hover_text("Delete this program from the library").clicked() {
                        action = Some(LibAction::Delete(i));
                    }
                });
            });
        egui::ScrollArea::vertical().id_salt("progscroll").auto_shrink([false, false]).show(ui, |ui| {
            let mut open = self.open_field.filter(|(k, _)| *k == i).map(|(_, f)| f);
            if program_editor(ui, &mut self.lib.programs[i], &self.app_settings.safety, &mut open) {
                self.save_lib(&ctx);
            }
            self.open_field = open.map(|f| (i, f));
            ui.add_space(22.0);
            self.lib_photos_ui(ui, i);
        });
        if let Some(a) = action {
            self.lib_action(&ctx, a);
        }
    }

    /// What is set for slot `i`, as a title (the library name when the program is a saved one)
    /// and a line with its main settings.
    fn slot_program_text(&self, i: usize, programs_tab: bool) -> (String, String) {
        let slot = &self.slots[i];
        match &slot.program {
            Some(p) => {
                let title = match self.lib.programs.iter().find(|s| &s.program == p) {
                    Some(s) => s.name.clone(),
                    None => format!("{} {} (not in library)", p.type_name(), p.mode_name()),
                };
                (title, p.summary())
            }
            None => match &slot.status {
                // Over Bluetooth the charger does not send its program, only what it is doing.
                Some(st) if st.state > 0 && st.state < 128 => (
                    format!(
                        "{} {}",
                        protocol::TYPE_NAMES[st.batt_type.min(protocol::MAX_TYPE) as usize],
                        protocol::mode_names(st.batt_type)[st.mode.min(4) as usize]
                    ),
                    "Set on the charger – its settings can only be read over USB".into(),
                ),
                _ => (
                    "No program".into(),
                    if programs_tab { "Drag one here from the library" } else { "Choose one on the Programs tab" }.into(),
                ),
            },
        }
    }

    /// How a slot's tile is shown: empty, a cell without a program, a cell with a program,
    /// or a cell whose voltage does not fit the battery type set for the slot.
    fn slot_look(&self, i: usize) -> SlotLook {
        if !self.can_send() {
            return SlotLook::Empty;
        }
        let Some(st) = &self.slots[i].status else { return SlotLook::Empty };
        if !(st.mv >= 200 || (st.state > 0 && st.state < 128)) {
            return SlotLook::Empty;
        }
        let busy = st.state > 0 && st.state < 4;
        if !busy {
            if let Some((_, types)) = protocol::guess_cell(st.mv) {
                let prog_type = self.slots[i].program.as_ref().map(|p| p.batt_type).unwrap_or(st.batt_type);
                if !types.is_empty() && !types.contains(&prog_type) {
                    return SlotLook::Wrong;
                }
            }
        }
        if self.slots[i].program.is_some() {
            SlotLook::Ready
        } else {
            SlotLook::Cell
        }
    }

    /// The one status line of a slot row, and its colour.
    fn slot_status(&self, i: usize, look: SlotLook) -> (String, Color32) {
        let slot = &self.slots[i];
        let sent = slot.program.as_ref().map(|_| if slot.unsent { "not sent yet" } else { "program sent" });
        let with = |s: &str| match sent {
            Some(x) => format!("{s} · {x}"),
            None => s.to_string(),
        };
        if !self.can_send() {
            return (with("Not connected"), MUTED);
        }
        let Some(st) = &slot.status else { return (with("Waiting for the charger…"), MUTED) };
        if st.is_error() {
            return (format!("⚠ {}", st.state_text()), WRONG_FG);
        }
        if st.state > 0 && st.state < 4 {
            return (format!("{} · {:.3} V", st.state_text(), st.mv as f32 / 1000.0), ACCENT);
        }
        match look {
            SlotLook::Wrong => {
                let guess = protocol::guess_cell(st.mv).map_or("", |g| g.0);
                let short = guess.split([':', '(', ',']).next().unwrap_or("").trim();
                let short = short.strip_suffix(" cell").unwrap_or(short);
                (format!("Does not fit this {short} cell"), WRONG_FG)
            }
            SlotLook::Empty => (with("No cell in this slot"), MUTED),
            _ => {
                let what = if st.state == 4 { "Done" } else { "Cell in slot" };
                match sent {
                    Some(_) => (with(what), MUTED),
                    None => (format!("{what} · drag a program here"), MUTED),
                }
            }
        }
    }

    /// Warnings for slot `i` that its row only marks (the details are in its tooltip): the
    /// unchecked community program and the program's own warnings. The voltage mismatch is
    /// left out: the "Wrong" label shows it.
    fn slot_notes(&self, i: usize) -> Vec<String> {
        let mut out = Vec::new();
        if self.slot_unchecked(i).is_some() {
            out.push("From community database – unchecked: compare this program with the label on the cell, then mark it as checked in the Programs tab.".to_string());
        }
        for w in self.slot_warnings(i) {
            if w.kind != WarningKind::CellVoltageMismatch {
                out.push(w.text);
            }
        }
        out
    }

    /// Everything about slot `i` that does not fit on its row (its tooltip).
    fn slot_details(&self, ui: &mut egui::Ui, i: usize) {
        ui.set_max_width(340.0);
        let (title, line) = self.slot_program_text(i, true);
        ui.label(RichText::new(title).strong());
        ui.label(RichText::new(line).size(12.0).color(MUTED));
        if let Some(st) = self.slots[i].status.as_ref().filter(|_| self.can_send()) {
            if st.is_error() {
                if let Some(h) = st.error_help() {
                    ui.add(egui::Label::new(RichText::new(h).color(WRONG_FG)).wrap());
                }
            } else if let Some((guess, types)) = protocol::guess_cell(st.mv) {
                let busy = st.state > 0 && st.state < 4;
                let mut info = format!("{:.3} V  {:.1} °C", st.mv as f32 / 1000.0, st.temp_tenths as f32 / 10.0);
                if st.ir_mohm > 0 {
                    info += &format!("  {} mΩ", st.ir_mohm);
                }
                ui.label(RichText::new(info).size(12.5).color(C_VOLT));
                if busy {
                    let set = TYPE_NAMES[st.batt_type.min(protocol::MAX_TYPE) as usize];
                    ui.label(RichText::new(format!("{} – {set}", st.state_text())).size(12.5).color(MUTED));
                } else {
                    ui.label(RichText::new(format!("Looks like: {guess}")).size(12.5));
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "The MC3000 cannot measure what kind of cell it is. This is a guess from the resting voltage; \
                                 check the label on the cell (or use Recognise a cell with Claude).",
                            )
                            .size(11.5)
                            .color(MUTED),
                        )
                        .wrap(),
                    );
                    let prog_type = self.slots[i].program.as_ref().map(|p| p.batt_type).unwrap_or(st.batt_type);
                    if !types.is_empty() && !types.contains(&prog_type) {
                        let prog = TYPE_NAMES[prog_type.min(protocol::MAX_TYPE) as usize];
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "⚠ Set to {prog}: the voltage does not fit the battery type of this slot's program. Check the cell before you start."
                                ))
                                .size(12.5)
                                .color(WRONG_FG),
                            )
                            .wrap(),
                        );
                    }
                }
            }
        }
        for n in self.slot_notes(i) {
            ui.add(egui::Label::new(RichText::new(format!("⚠ {n}")).size(12.5).color(WARN)).wrap());
        }
        ui.label(RichText::new("Drag onto another slot to copy it · right-click for more").size(11.5).color(MUTED));
    }

    /// Right column of the Programs tab: the four charger slots and the start button.
    fn slots_column(&mut self, ctx: &egui::Context) {
        let w = if ctx.screen_rect().width() < 1100.0 { 300.0 } else { 350.0 };
        egui::SidePanel::right("slots")
            .resizable(false)
            .exact_width(w)
            .show_separator_line(false)
            .frame(egui::Frame::NONE.fill(SIDE).inner_margin(egui::Margin { left: 24, right: 24, top: 16, bottom: 24 }))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Charger slots").font(semibold(16.0)));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // The charger only sends its programs back over USB.
                        if self.connected && link(ui, "⟲ Read all", MUTED).on_hover_text("Read the programs of all slots back from the charger").clicked() {
                            for s in 0..4 {
                                self.send(Cmd::ReadProgram(s));
                            }
                        }
                    });
                });
                ui.add_space(6.0);
                ui.spacing_mut().item_spacing.y = 10.0;
                for i in 0..4 {
                    self.slot_row(ui, ctx, i);
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    let w = ui.available_width();
                    self.start_button(ui, w, true);
                });
            });
    }

    /// One slot: number, program, one status line and a label (Ready, Wrong or Cell). Send,
    /// Clear and Read show while the pointer is on the row, and in its right-click menu.
    /// Drag it onto another slot to copy its program; drop a library program on it.
    fn slot_row(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, i: usize) {
        let look = self.slot_look(i);
        let has = self.slots[i].program.is_some();
        let (title, _) = self.slot_program_text(i, true);
        let (status, status_color) = self.slot_status(i, look);
        let warned = !self.slot_notes(i).is_empty();
        let in_lib = self.slots[i].program.as_ref().map_or(true, |p| self.lib.programs.iter().any(|s| &s.program == p));
        let (can_send, usb) = (self.can_send(), self.connected);

        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 64.0), egui::Sense::hover());
        // One response under the whole row: drag source, drop target, tooltip and menu.
        let sense = if has { egui::Sense::click_and_drag() } else { egui::Sense::click() };
        let row = ui.interact(rect, ui.id().with(("slot-row", i)), sense);
        if has {
            row.dnd_set_drag_payload(DragSlot(i));
        }
        let p = ui.painter().clone();
        if look == SlotLook::Empty {
            dashed_rect(&p, rect.shrink(0.5), 10.0, Stroke::new(1.0_f32, DASH));
        } else {
            p.rect_filled(rect, 10.0, FIELD);
        }
        let disc = Pos2::new(rect.left() + 28.0, rect.center().y);
        p.circle_filled(disc, 14.0, DISC);
        p.text(disc, egui::Align2::CENTER_CENTER, (i + 1).to_string(), egui::FontId::proportional(13.0), TEXT);

        let mut act: Option<SlotAct> = None;
        let mut right = rect.right() - 14.0;
        let dragging = egui::DragAndDrop::has_any_payload(ctx);
        if (ui.rect_contains_pointer(rect) || row.context_menu_opened()) && !dragging {
            let area = egui::Rect::from_min_max(Pos2::new(rect.center().x - 30.0, rect.top()), Pos2::new(right, rect.bottom()));
            let mut b = ui.new_child(egui::UiBuilder::new().max_rect(area).layout(egui::Layout::right_to_left(egui::Align::Center)));
            b.spacing_mut().item_spacing.x = 12.0;
            let clear = b
                .add_enabled_ui(has, |ui| link(ui, "Clear", MUTED))
                .inner
                .on_hover_text("Take the program out of this slot here in the app. The charger keeps whatever was last sent to it.");
            if clear.clicked() {
                act = Some(SlotAct::Clear);
            }
            if b.add_enabled_ui(can_send && has, |ui| link(ui, "Send", ACCENT)).inner.on_hover_text("Send this program to the charger").clicked() {
                act = Some(SlotAct::Send);
            }
            if usb && link(&mut b, "Read", MUTED).on_hover_text("Read this slot's program back from the charger").clicked() {
                act = Some(SlotAct::Read);
            }
            right = b.min_rect().left() - 10.0;
        } else if let Some((text, bg, fg)) = match look {
            SlotLook::Ready => Some(("Ready", READY_BG, READY_FG)),
            SlotLook::Cell => Some(("Cell", CHIP_ON, CHIP_ON_TEXT)),
            SlotLook::Wrong => {
                // Blink the label: a cell with a program that does not fit it.
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
                let on = (ui.input(|i| i.time) * 2.5) as i64 % 2 == 0;
                Some(if on { ("Wrong", WRONG_BG, WRONG_FG) } else { ("Wrong", WRONG_BG.gamma_multiply(0.45), WRONG_FG.gamma_multiply(0.45)) })
            }
            SlotLook::Empty => None,
        } {
            let r = pill_rect(&p, ui, Pos2::new(right, rect.center().y), text, bg, fg);
            right = r.left() - 10.0;
        }
        if warned {
            let c = Pos2::new(right - 7.0, rect.center().y);
            p.text(c, egui::Align2::CENTER_CENTER, "⚠", egui::FontId::proportional(14.0), WARN);
            right -= 22.0;
        }
        let x = rect.left() + 54.0;
        let room = (right - x).max(20.0);
        let (title, title_color) = if look == SlotLook::Empty && !has { ("Drag a program here".to_string(), MUTED) } else { (title, TEXT) };
        let g = truncated(ui, &title, egui::FontId::proportional(14.0), title_color, room);
        p.galley(Pos2::new(x, rect.center().y - 18.0), g, title_color);
        let g = truncated(ui, &status, egui::FontId::proportional(12.0), status_color, room);
        p.galley(Pos2::new(x, rect.center().y + 3.0), g, status_color);

        let row = row.on_hover_ui(|ui| self.slot_details(ui, i));
        row.context_menu(|ui| {
            ui.set_min_width(170.0);
            if usb && ui.button("Read").on_hover_text("Read this slot's program back from the charger").clicked() {
                act = Some(SlotAct::Read);
                ui.close_menu();
            }
            if ui.add_enabled(can_send && has, egui::Button::new("Send")).clicked() {
                act = Some(SlotAct::Send);
                ui.close_menu();
            }
            if !in_lib && ui.button("Save to library").clicked() {
                act = Some(SlotAct::Save);
                ui.close_menu();
            }
            let clear = ui
                .add_enabled(has, egui::Button::new("Clear"))
                .on_hover_text("Take the program out of this slot here in the app. The charger keeps whatever was last sent to it.");
            if clear.clicked() {
                act = Some(SlotAct::Clear);
                ui.close_menu();
            }
        });

        // Drop target for a program dragged from the library or from another slot.
        let from_slot = row.dnd_hover_payload::<DragSlot>().map_or(false, |d| d.0 != i);
        if row.dnd_hover_payload::<DragProgram>().is_some() || from_slot {
            p.rect_stroke(rect, 10.0, Stroke::new(2.0_f32, ACCENT), egui::StrokeKind::Inside);
        }
        // Releasing takes the payload whatever its kind, so first look which kind it is.
        let dropped: Option<Program> = if row.dnd_hover_payload::<DragProgram>().is_some() {
            row.dnd_release_payload::<DragProgram>().and_then(|d| self.lib.programs.get(d.0).map(|s| s.program.clone()))
        } else if let Some(d) = row.dnd_release_payload::<DragSlot>() {
            if d.0 != i { self.slots[d.0].program.clone() } else { None }
        } else {
            None
        };
        if let Some(program) = dropped {
            if self.put_in_slot(ctx, i, program) {
                self.say(ctx, "Copied – press ‘Send’ or ‘Start’");
            }
        }

        match act {
            Some(SlotAct::Read) => self.send(Cmd::ReadProgram(i as u8)),
            Some(SlotAct::Send) => self.request_send(vec![i]),
            Some(SlotAct::Save) => {
                if let Some(p) = self.slots[i].program.clone() {
                    let name = self.lib.unique_name(&format!("Slot {} – {}", i + 1, p.summary()));
                    self.lib.programs.push(Saved { name, note: String::new(), program: p, origin: None, photos: Vec::new() });
                    self.selected = Some(self.lib.programs.len() - 1);
                    self.save_lib(ctx);
                }
            }
            Some(SlotAct::Clear) => {
                self.slots[i].program = None;
                self.slots[i].unsent = false;
            }
            None => {}
        }
    }
}

/// What a slot row's buttons or menu asked for.
#[derive(Clone, Copy)]
enum SlotAct {
    Read,
    Send,
    Save,
    Clear,
}

/// The cell sizes a program of the library names in its name or note.
fn lib_sizes(s: &Saved) -> Vec<&'static str> {
    share::sizes_named(&format!("{} {}", s.name, s.note))
}

#[derive(Clone, Copy)]
enum LibAction {
    Duplicate(usize),
    Swap(usize, usize),
    Delete(usize),
    MarkChecked(usize),
    Share(usize),
    /// Put the program in these slots and send it to the charger.
    /// (None = all four slots.)
    SendTo(usize, Option<usize>),
    Import,
    Export,
}

fn lib_file_items(ui: &mut egui::Ui, action: &mut Option<LibAction>) {
    if ui.button("Import…").clicked() {
        *action = Some(LibAction::Import);
        ui.close_menu();
    }
    if ui.button("Export all…").clicked() {
        *action = Some(LibAction::Export);
        ui.close_menu();
    }
}

/// Manual p.11: voltages per battery type.
const VOLT_TABLE: [[&str; 6]; 10] = [
    ["Type", "Nominal", "Charge max", "Storage", "Discharge", "Charge / discharge rate"],
    ["NiMH / Eneloop", "1.20", "1.65", "—", "1.00", "0.5C / 0.2C"],
    ["NiCd", "1.20", "1.65", "—", "0.90", "0.1-0.5C / 0.2C"],
    ["NiZn", "1.65", "1.90", "—", "1.30", "0.5C / 0.2C"],
    ["RAM", "1.50", "1.65", "—", "0.90", "0.5C / 0.2C"],
    ["LiIon", "3.6/3.7", "4.20", "3.80", "3.00", "0.5C / 0.2C"],
    ["LiIo4.35", "3.80", "4.35", "3.90", "3.30", "0.5C / 0.2C"],
    ["LiFePO4", "3.20", "3.60", "3.30", "2.40", "1C / 0.5C"],
    ["LTO", "2.2/2.4", "2.85", "2.40", "1.80", "1C / 0.5C"],
    ["Na-ion", "3.00", "4.00", "3.10", "2.00", "0.5C / 0.2C"],
];

/// SETUP items the charger keeps to itself (not in the USB or Bluetooth protocol).
const ONLY_ON_CHARGER: [&str; 12] = [
    "Language and UI mode (Simple / Advanced)",
    "Slot program names and Save To defaults",
    "LCD contrast",
    "Key beep",
    "Soft charge",
    "Hide battery types",
    "Info message time",
    "Bluetooth on/off",
    "Favourite programs (UP/DOWN + SNB keys)",
    "Trickle time",
    "User voltage/current calibration",
    "Battery IR measuring and dummy charge current",
];

/// One line per warning, in the warning colour (long texts wrap).
fn warning_lines(ui: &mut egui::Ui, warnings: &[Warning]) {
    for w in warnings {
        let t = RichText::new(format!("⚠ {}", w.text)).size(12.5).color(WARN);
        ui.add(egui::Label::new(t).wrap());
    }
}

/// Inter (regular, medium, semibold) first; egui's own fonts behind it for the signs and emoji
/// Inter lacks. Monospace stays egui's.
fn fonts() -> egui::FontDefinitions {
    use egui::{FontData, FontFamily};
    use std::sync::Arc;
    let mut f = egui::FontDefinitions::default();
    let fallback = f.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    for (name, bytes, family) in [
        ("Inter-Regular", &include_bytes!("../assets/fonts/Inter-Regular.ttf")[..], FontFamily::Proportional),
        ("Inter-Medium", &include_bytes!("../assets/fonts/Inter-Medium.ttf")[..], FontFamily::Name(MEDIUM.into())),
        ("Inter-SemiBold", &include_bytes!("../assets/fonts/Inter-SemiBold.ttf")[..], FontFamily::Name(SEMIBOLD.into())),
    ] {
        f.font_data.insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
        let mut list = vec![name.to_owned()];
        list.extend(fallback.iter().cloned());
        f.families.insert(family, list);
    }
    f
}

fn medium(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name(MEDIUM.into()))
}

fn semibold(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name(SEMIBOLD.into()))
}

/// The look of the whole app: the palette above, no borders, rounded corners.
fn visuals() -> egui::Visuals {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = SURFACE;
    v.window_stroke = Stroke::new(1.0_f32, LINE);
    v.window_corner_radius = 12.into();
    v.menu_corner_radius = 8.into();
    v.extreme_bg_color = FIELD;
    v.faint_bg_color = FIELD;
    v.code_bg_color = FIELD;
    v.hyperlink_color = ACCENT;
    v.warn_fg_color = WARN;
    v.error_fg_color = C_TEMP;
    v.selection.bg_fill = CHIP_ON;
    v.selection.stroke = Stroke::new(1.0_f32, CHIP_ON_TEXT);
    v.slider_trailing_fill = true;
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = SURFACE;
    w.noninteractive.weak_bg_fill = SURFACE;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, LINE);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    w.inactive.bg_fill = DISC;
    w.inactive.weak_bg_fill = SELECTED;
    w.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    w.hovered.bg_fill = Color32::from_rgb(0x3a, 0x41, 0x50);
    w.hovered.weak_bg_fill = Color32::from_rgb(0x2e, 0x33, 0x3d);
    w.hovered.fg_stroke = Stroke::new(1.5_f32, Color32::WHITE);
    w.active.bg_fill = Color32::from_rgb(0x44, 0x4c, 0x5c);
    w.active.weak_bg_fill = Color32::from_rgb(0x35, 0x3b, 0x47);
    w.active.fg_stroke = Stroke::new(2.0_f32, Color32::WHITE);
    w.open.bg_fill = SELECTED;
    w.open.weak_bg_fill = SELECTED;
    w.open.fg_stroke = Stroke::new(1.0_f32, TEXT);
    for s in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
        s.bg_stroke = Stroke::NONE;
        s.corner_radius = 8.into();
    }
    w.noninteractive.corner_radius = 8.into();
    v
}

/// A card: the surface colour, round corners, no border.
fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::NONE
        .fill(SURFACE)
        .corner_radius(12.0)
        .inner_margin(14.0)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// A tab in the top bar: plain text, the chosen one with a blue line under it.
fn tab_button(ui: &mut egui::Ui, name: &str, selected: bool) -> egui::Response {
    let font = if selected { medium(14.0) } else { egui::FontId::proportional(14.0) };
    let g = ui.fonts(|f| f.layout_no_wrap(name.to_string(), font, Color32::PLACEHOLDER));
    let (rect, r) = ui.allocate_exact_size(Vec2::new(g.size().x, ui.available_height()), egui::Sense::click());
    let color = if selected || r.hovered() { TEXT } else { MUTED };
    ui.painter().galley(Pos2::new(rect.left(), rect.center().y - g.size().y / 2.0), g, color);
    if selected {
        ui.painter().rect_filled(egui::Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - 2.0), rect.right_bottom()), 0.0, ACCENT);
    }
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A button that is only text (underlined while the pointer is on it).
fn link(ui: &mut egui::Ui, text: impl Into<RichText>, color: Color32) -> egui::Response {
    let r = ui.add(egui::Button::new(text.into().color(color)).frame(false).wrap_mode(egui::TextWrapMode::Extend));
    if r.hovered() && r.enabled() {
        let y = r.rect.bottom() - 3.0;
        ui.painter().hline(r.rect.x_range().shrink(ui.spacing().button_padding.x), y, Stroke::new(1.0_f32, color));
    }
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A filter button: a pill, blue when on. True when clicked. (The caller sets the padding:
/// `chip_spacing`.)
fn chip(ui: &mut egui::Ui, text: &str, on: bool) -> bool {
    let t = RichText::new(text).size(12.0).color(if on { CHIP_ON_TEXT } else { CHIP_TEXT });
    ui.add(egui::Button::new(t).fill(if on { CHIP_ON } else { CHIP }).corner_radius(99).wrap_mode(egui::TextWrapMode::Extend))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// Spacing and padding for a row of `chip`s.
fn chip_spacing(ui: &mut egui::Ui) {
    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
    ui.spacing_mut().button_padding = Vec2::new(12.0, 5.0);
}

/// A label in a pill, laid out in the ui.
fn pill(ui: &mut egui::Ui, text: &str, bg: Color32, fg: Color32) -> egui::Response {
    let g = ui.fonts(|f| f.layout_no_wrap(text.to_string(), egui::FontId::proportional(12.0), fg));
    let (rect, r) = ui.allocate_exact_size(g.size() + Vec2::new(20.0, 6.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 99.0, bg);
    ui.painter().galley(rect.min + Vec2::new(10.0, 3.0), g, fg);
    r
}

/// A label in a pill, painted with its right edge and middle at `right_center`. Its rect.
fn pill_rect(p: &egui::Painter, ui: &egui::Ui, right_center: Pos2, text: &str, bg: Color32, fg: Color32) -> egui::Rect {
    let g = ui.fonts(|f| f.layout_no_wrap(text.to_string(), egui::FontId::proportional(12.0), fg));
    let size = g.size() + Vec2::new(20.0, 6.0);
    let rect = egui::Rect::from_min_size(Pos2::new(right_center.x - size.x, right_center.y - size.y / 2.0), size);
    p.rect_filled(rect, 99.0, bg);
    p.galley(rect.min + Vec2::new(10.0, 3.0), g, fg);
    rect
}

/// The main button of a window (green).
fn go_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).color(ON_GO)).fill(GO)
}

/// A button for an action that cannot be undone or needs care (red).
fn danger_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).color(WRONG_FG)).fill(WRONG_BG)
}

/// One line of text that ends in "…" when it is wider than `width`.
fn truncated(ui: &egui::Ui, text: &str, font: egui::FontId, color: Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = egui::text::TextWrapping { max_width: width, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    ui.fonts(|f| f.layout_job(job))
}

/// A rounded rectangle with a dashed border.
fn dashed_rect(p: &egui::Painter, rect: egui::Rect, radius: f32, stroke: Stroke) {
    let r = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
    let mut pts = Vec::new();
    let corners = [
        (Pos2::new(rect.right() - r, rect.top() + r), -90.0_f32),
        (Pos2::new(rect.right() - r, rect.bottom() - r), 0.0),
        (Pos2::new(rect.left() + r, rect.bottom() - r), 90.0),
        (Pos2::new(rect.left() + r, rect.top() + r), 180.0),
    ];
    for (c, start) in corners {
        for k in 0..=6 {
            let a = (start + 15.0 * k as f32).to_radians();
            pts.push(c + Vec2::new(a.cos(), a.sin()) * r);
        }
    }
    pts.push(pts[0]);
    p.extend(egui::Shape::dashed_line(&pts, stroke, 4.0, 3.0));
}

/// What was done in `search_and_filters`.
enum FilterEvent {
    /// Pill `.1` of group `.0` was clicked (on or off).
    Toggle(usize, usize),
    /// "Clear": every filter off.
    Clear,
    /// The filters were opened or closed (to be saved).
    OpenChanged,
}

/// The search field of a list (no border, a × to clear it) with a "Filters" button beside it.
/// Open, the pills show in their groups (`groups`: a label and its pills, each with whether it
/// is on); closed, only the pills that are on. The first of `hints` that fits is shown.
fn search_and_filters(
    ui: &mut egui::Ui,
    text: &mut String,
    hints: &[&str],
    clear_tip: &str,
    open: &mut bool,
    groups: &[(&str, Vec<(String, bool)>)],
) -> Option<FilterEvent> {
    let mut ev = None;
    // A group shows when there is a choice, or when a pill of it is on (to turn it off).
    let visible: Vec<usize> = (0..groups.len()).filter(|&g| groups[g].1.len() > 1 || groups[g].1.iter().any(|(_, on)| *on)).collect();
    let active = groups.iter().flat_map(|(_, items)| items).filter(|(_, on)| *on).count();
    let button = !visible.is_empty();
    ui.horizontal(|ui| {
        let label = if active > 0 { format!("Filters · {active}") } else { "Filters".to_string() };
        let g = ui.fonts(|f| f.layout_no_wrap(label, egui::FontId::proportional(13.0), CHIP_TEXT));
        // Padding 12, the text, 6, a chevron of 8, padding 12.
        let bw = g.size().x + 38.0;
        let gap = ui.spacing().item_spacing.x;
        // A link has no padding.
        let x_w = ui.fonts(|f| f.glyph_width(&egui::TextStyle::Button.resolve(ui.style()), '×'));
        let reserve = if button { bw + gap } else { 0.0 } + if text.is_empty() { 0.0 } else { x_w + gap };
        let margin = egui::Margin::symmetric(12, 8);
        // The width of a text field is without its margin.
        let inner = ui.available_width() - reserve - margin.sum().x;
        let body = egui::TextStyle::Body.resolve(ui.style());
        let fits = |h: &str| ui.fonts(|f| f.layout_no_wrap(h.to_string(), body.clone(), MUTED).size().x) <= inner;
        let hint = hints.iter().copied().find(|h| fits(h)).or(hints.last().copied()).unwrap_or_default();
        let field = ui.add(egui::TextEdit::singleline(text).hint_text(hint).margin(margin).desired_width(inner));
        if !text.is_empty() && link(ui, "×", MUTED).on_hover_text(clear_tip).clicked() {
            text.clear();
        }
        if button {
            // As high as the field (its rect is without the margin).
            let (rect, r) = ui.allocate_exact_size(Vec2::new(bw, field.rect.height() + margin.sum().y), egui::Sense::click());
            let fill = if r.hovered() { ui.visuals().widgets.hovered.weak_bg_fill } else { CHIP };
            let p = ui.painter();
            p.rect_filled(rect, 8.0, fill);
            let text_y = rect.center().y - g.size().y / 2.0;
            p.galley(Pos2::new(rect.left() + 12.0, text_y), g, CHIP_TEXT);
            let c = Pos2::new(rect.right() - 16.0, rect.center().y);
            let d = if *open { -2.0 } else { 2.0 }; // down when closed, up when open
            p.add(egui::Shape::line(vec![c + Vec2::new(-4.0, -d), c + Vec2::new(0.0, d), c + Vec2::new(4.0, -d)], Stroke::new(1.5_f32, CHIP_TEXT)));
            let tip = if *open { "Hide the filters" } else { "Show the filters" };
            if r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip).clicked() {
                *open = !*open;
                ev = Some(FilterEvent::OpenChanged);
            }
        }
    });
    if !button {
        return ev;
    }
    let clear = |ui: &mut egui::Ui, ev: &mut Option<FilterEvent>| {
        if link(ui, RichText::new("Clear").size(12.0), MUTED).on_hover_text("Turn all filters off").clicked() {
            *ev = Some(FilterEvent::Clear);
        }
    };
    if *open {
        for (n, &g) in visible.iter().enumerate() {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(groups[g].0).size(11.0).color(MUTED));
                if n == 0 && active > 0 {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().button_padding = Vec2::ZERO;
                        clear(ui, &mut ev);
                    });
                }
            });
            ui.add_space(2.0);
            ui.horizontal_wrapped(|ui| {
                chip_spacing(ui);
                for (k, (t, on)) in groups[g].1.iter().enumerate() {
                    if chip(ui, t, *on) {
                        ev = Some(FilterEvent::Toggle(g, k));
                    }
                }
            });
        }
    } else if active > 0 {
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            chip_spacing(ui);
            for (g, (_, items)) in groups.iter().enumerate() {
                for (k, (t, on)) in items.iter().enumerate() {
                    if *on && chip(ui, t, true) {
                        ev = Some(FilterEvent::Toggle(g, k));
                    }
                }
            }
            clear(ui, &mut ev);
        });
    }
    ev
}

/// One line in which every digit is as wide as the widest: Inter's figures are proportional and
/// a live value should not jitter. The galley and its width (with the room after a last digit).
fn tabular(ui: &egui::Ui, text: &str, font: egui::FontId, color: Color32) -> (std::sync::Arc<egui::Galley>, f32) {
    use egui::text::{LayoutJob, LayoutSection, TextFormat};
    let (digit, widths) = ui.fonts(|f| {
        let digit = ('0'..='9').map(|c| f.glyph_width(&font, c)).fold(0.0_f32, f32::max);
        (digit, text.chars().map(|c| f.glyph_width(&font, c)).collect::<Vec<f32>>())
    });
    let format = TextFormat { font_id: font, color, ..Default::default() };
    let mut job = LayoutJob { text: text.to_owned(), ..Default::default() };
    // Each digit is a section of its own, centred in a digit-wide cell by the leading space of
    // its own section and of the next.
    let (mut start, mut carry) = (0, 0.0);
    for ((i, c), w) in text.char_indices().zip(widths) {
        if !c.is_ascii_digit() {
            continue;
        }
        if start < i {
            job.sections.push(LayoutSection { leading_space: carry, byte_range: start..i, format: format.clone() });
            carry = 0.0;
        }
        let pad = (digit - w) / 2.0;
        job.sections.push(LayoutSection { leading_space: carry + pad, byte_range: i..i + 1, format: format.clone() });
        carry = pad;
        start = i + 1;
    }
    if start < text.len() {
        job.sections.push(LayoutSection { leading_space: carry, byte_range: start..text.len(), format });
        carry = 0.0;
    }
    let g = ui.fonts(|f| f.layout_job(job));
    let w = g.size().x + carry;
    (g, w)
}

/// A value with tabular digits in a box at least `width` wide, against its right edge when
/// `right`. A fixed box keeps what is around a live value still.
fn value(ui: &mut egui::Ui, text: &str, font: egui::FontId, color: Color32, width: f32, right: bool, sense: egui::Sense) -> egui::Response {
    let (g, w) = tabular(ui, text, font, color);
    let (rect, r) = ui.allocate_exact_size(Vec2::new(width.max(w), g.size().y), sense);
    let x = if right { rect.right() - w } else { rect.left() };
    ui.painter().galley(Pos2::new(x, rect.top()), g, color);
    r
}

/// A row of a card: the name on the left, the value (tabular digits) against the right edge.
fn value_row(ui: &mut egui::Ui, name: &str, v: &str, size: f32, color: Color32, help: &str) {
    ui.horizontal(|ui| {
        let r = ui.label(RichText::new(name).color(MUTED));
        if !help.is_empty() {
            r.on_hover_text(help);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            value(ui, v, egui::FontId::proportional(size), color, 0.0, true, egui::Sense::hover());
        });
    });
}

/// Rows laid out in `cols` columns, left to right and then down; the rows of one line start
/// at the same height.
fn in_columns<T>(ui: &mut egui::Ui, items: &[T], mut cell: impl FnMut(&mut egui::Ui, &T)) {
    const GAP: f32 = 40.0;
    let avail = ui.available_width();
    let cols = if avail >= 440.0 { 2 } else { 1 };
    let w = ((avail - GAP * (cols - 1) as f32) / cols as f32).floor();
    let inner_x = ui.spacing().item_spacing.x;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for line in items.chunks(cols) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                for it in line {
                    ui.allocate_ui_with_layout(Vec2::new(w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.set_width(w);
                        ui.spacing_mut().item_spacing.x = inner_x;
                        cell(ui, it);
                    });
                }
            });
        }
    });
}

/// "label … value" on one line, the full width of the ui (painted; `id` makes it clickable).
fn value_line(ui: &mut egui::Ui, label: &str, value: &str, value_color: Color32, height: f32, id: Option<egui::Id>) -> egui::Response {
    let w = ui.available_width();
    let (rect, r) = ui.allocate_exact_size(Vec2::new(w, height), egui::Sense::hover());
    let r = match id {
        Some(id) => ui.interact(rect, id, egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand),
        None => r,
    };
    let font = egui::FontId::proportional(14.0);
    let lg = ui.fonts(|f| f.layout_no_wrap(label.to_string(), font.clone(), MUTED));
    let lw = lg.size().x;
    let p = ui.painter();
    p.galley(Pos2::new(rect.left(), rect.center().y - lg.size().y / 2.0), lg, MUTED);
    let vg = truncated(ui, value, font, value_color, (w - lw - 16.0).max(20.0));
    p.galley(Pos2::new(rect.right() - vg.size().x, rect.center().y - vg.size().y / 2.0), vg, value_color);
    r
}

/// Settings as "label … value" rows in two columns, each with a thin line under it.
fn value_rows(ui: &mut egui::Ui, rows: &[(&'static str, String)]) {
    in_columns(ui, rows, |ui, (label, value)| {
        value_line(ui, label, value, TEXT, 36.0, None);
        let r = ui.min_rect();
        ui.painter().hline(r.x_range(), r.bottom(), Stroke::new(1.0_f32, LINE));
    });
}

/// Drag-and-drop payload: index of a library program being dragged to a slot.
struct DragProgram(usize);

#[derive(Clone, Copy, PartialEq)]
enum SlotLook {
    Empty,
    Cell,
    Ready,
    Wrong,
}

/// A slot's program being dragged to another slot.
#[derive(Clone, Copy)]
struct DragSlot(usize);

/// One program in the library list: name on top, type, mode and current below.
fn library_row(ui: &mut egui::Ui, s: &Saved, selected: bool, community: Option<&str>) -> egui::Response {
    let w = ui.available_width();
    let unchecked = s.unchecked();
    let (rect, r) = ui.allocate_exact_size(Vec2::new(w, if unchecked { 66.0 } else { 50.0 }), egui::Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    let bg = if selected {
        SELECTED
    } else if r.hovered() {
        HOVER
    } else {
        Color32::TRANSPARENT
    };
    painter.rect_filled(rect, 8.0, bg);
    let x = rect.left() + 12.0;
    let room = w - 24.0;
    // A community program carries a badge at the end of its second line (the name keeps its room).
    let badge = community.map(|by| {
        let b = pill_rect(&painter, ui, Pos2::new(rect.right() - 10.0, rect.top() + 37.0), "community", CHIP_ON, CHIP_ON_TEXT);
        if r.hovered() {
            r.clone().on_hover_text(format!("In the community database, shared by {by}"));
        }
        b.width() + 8.0
    });
    let name = truncated(ui, &s.name, egui::FontId::proportional(14.0), TEXT, room);
    painter.galley(Pos2::new(x, rect.top() + 9.0), name, TEXT);
    let line = truncated(ui, &short_summary(&s.program), egui::FontId::proportional(12.0), MUTED, room - badge.unwrap_or(0.0));
    painter.galley(Pos2::new(x, rect.top() + 29.0), line, MUTED);
    if unchecked {
        let warn = truncated(ui, "⚠ from community database – unchecked", egui::FontId::proportional(11.5), WARN, w - 16.0);
        painter.galley(Pos2::new(x, rect.top() + 46.0), warn, WARN);
    }
    r
}

/// "Eneloop · Charge · 0.95 A" (with the discharge current when the mode discharges).
fn short_summary(p: &Program) -> String {
    use protocol::{MODE_CHARGE, MODE_DISCHARGE};
    let a = |ma: u16| format!("{:.2} A", ma as f32 / 1000.0);
    let current = match p.mode {
        MODE_CHARGE => a(p.charge_current),
        MODE_DISCHARGE => a(p.discharge_current),
        _ => format!("{} / {}", a(p.charge_current), a(p.discharge_current)),
    };
    format!("{} · {} · {current}", p.type_name(), p.mode_name())
}

/// A setting of the program editor: a row that opens to change it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Field {
    Capacity,
    CCurrent,
    DCurrent,
    ChargeEnd,
    CutV,
    Termination,
    DReduce,
    DeltaPeak,
    Trickle,
    CRest,
    DRest,
    CycleCount,
    CycleMode,
    Restart,
    CutTemp,
    CutTime,
    Note,
}

/// The settings that matter for the program's type and mode, in the charger's order.
fn fields(p: &Program) -> Vec<Field> {
    use protocol::{has_peak, is_li, MODE_CHARGE, MODE_DISCHARGE, MODE_STORAGE};
    let ty = p.batt_type.min(protocol::MAX_TYPE);
    let storage = is_li(ty) && p.mode == MODE_STORAGE;
    let charges = p.mode != MODE_DISCHARGE;
    let discharges = p.mode != MODE_CHARGE;
    let mut f = vec![Field::Capacity];
    if charges {
        f.push(Field::CCurrent);
    }
    if discharges {
        f.push(Field::DCurrent);
    }
    if charges {
        f.push(Field::ChargeEnd);
    }
    if discharges && !storage {
        f.push(Field::CutV);
    }
    if charges && !has_peak(ty) {
        f.push(Field::Termination);
    }
    if discharges {
        f.push(Field::DReduce);
    }
    if charges && has_peak(ty) {
        f.push(Field::DeltaPeak);
        f.push(Field::Trickle);
    }
    if charges && discharges && !storage {
        f.push(Field::CRest);
    }
    if discharges && !storage {
        f.push(Field::DRest);
    }
    if p.mode == MODE_CYCLE {
        f.push(Field::CycleCount);
        f.push(Field::CycleMode);
    }
    if charges {
        f.push(Field::Restart);
    }
    f.extend([Field::CutTemp, Field::CutTime, Field::Note]);
    f
}

/// Break_in of a Ni cell sets the nominal capacity instead of a capacity cut.
fn nominal_capacity(p: &Program) -> bool {
    !protocol::is_li(p.batt_type.min(protocol::MAX_TYPE)) && p.mode == protocol::MODE_BREAKIN
}

/// A setting's name (the charger's own term) and its help text.
fn field_label(f: Field, p: &Program) -> (&'static str, &'static str) {
    let storage = protocol::is_li(p.batt_type.min(protocol::MAX_TYPE)) && p.mode == protocol::MODE_STORAGE;
    match f {
        Field::Capacity if nominal_capacity(p) => ("Nominal capacity", "The rated capacity of the cell; Break_in charges and checks against it"),
        Field::Capacity => ("Capacity", "Safety cut: the slot stops when this much has been charged or discharged (OFF = no limit)"),
        Field::CCurrent => ("C.Current", "Charge current (0.05-3.00 A). Over 2 A per slot only with 1-2 slots in use."),
        Field::DCurrent => ("D.Current", "Discharge current (0.05-2.00 A); the charger may lower it when it gets too warm"),
        Field::ChargeEnd if storage => ("Storage voltage", "The voltage the cell is brought to for storage"),
        Field::ChargeEnd => ("Target voltage", "Charge end voltage: charging stops (Li: switches to constant voltage) at this voltage"),
        Field::CutV => ("Cut voltage", "Discharge end voltage: discharging stops at this voltage"),
        Field::Termination => ("Termination", "Charging ends when the current has dropped to this value (constant-voltage phase)"),
        Field::DReduce => (
            "D.Reduce",
            "At the cut voltage the current is lowered step by step down to this value, for a more complete discharge (OFF = stop at once)",
        ),
        Field::DeltaPeak => ("Delta peak", "−ΔV: charging ends when the voltage has dropped this much after its peak (0 = 0dV, zero-delta-V)"),
        Field::Trickle => ("Trickle", "Small current after a full charge to keep the cell topped up"),
        Field::CRest => ("C.Resting", "Rest time after charging, before the next step"),
        Field::DRest => ("D.Resting", "Rest time after discharging, before the next step"),
        Field::CycleCount => ("Cycle count", "How many times the cycle is done"),
        Field::CycleMode => ("Cycle mode", "Order of the cycle: C = charge, D = discharge"),
        Field::Restart => ("Restart voltage", "After a full charge the slot charges again when the voltage drops below this (OFF = never)"),
        Field::CutTemp => ("Cut temperature", "The slot stops when the battery gets this warm (OFF = no limit)"),
        Field::CutTime => ("Cut time", "Safety timer: the slot stops after this many minutes per step (OFF = no limit)"),
        Field::Note => ("Note", "Your own note"),
    }
}

/// A setting's value as its closed row shows it.
fn field_value(f: Field, s: &Saved) -> String {
    let p = &s.program;
    let off = |v: u16, unit: &str| if v == 0 { "OFF".to_string() } else { format!("{v} {unit}") };
    match f {
        Field::Capacity if nominal_capacity(p) => format!("{} mAh", p.capacity.max(100)),
        Field::Capacity => off(p.capacity, "mAh"),
        Field::CCurrent => format!("{} mA", p.charge_current),
        Field::DCurrent => format!("{} mA", p.discharge_current),
        Field::ChargeEnd => format!("{} mV", p.charge_end_v),
        Field::CutV => format!("{} mV", p.discharge_end_v),
        Field::Termination => off(p.charge_end_current, "mA"),
        Field::DReduce => off(p.discharge_end_current, "mA"),
        Field::DeltaPeak => {
            if p.peak_sense_mv == 0 {
                "0dV".into()
            } else {
                format!("{} mV", p.peak_sense_mv)
            }
        }
        Field::Trickle => off(p.trickle_ma, "mA"),
        Field::CRest => format!("{} min", p.rest_min),
        Field::DRest => format!("{} min", p.d_rest_min),
        Field::CycleCount => p.cycle_count.to_string(),
        Field::CycleMode => CYCLE_MODES[p.cycle_mode.min(3) as usize].to_string(),
        Field::Restart => off(p.restart_v, "mV"),
        Field::CutTemp => off(p.cut_temp_c as u16, "°C"),
        Field::CutTime => off(p.cut_time_min, "min"),
        Field::Note => {
            if s.note.is_empty() {
                "—".into()
            } else {
                s.note.clone()
            }
        }
    }
}

/// The control of an open setting row: the slider with its number field (and the on/off tick
/// where the setting can be OFF). True when the note was left (to save it).
fn field_edit(ui: &mut egui::Ui, f: Field, s: &mut Saved, focus: bool) -> bool {
    let nominal = nominal_capacity(&s.program);
    let p = &mut s.program;
    let ty = p.batt_type.min(protocol::MAX_TYPE);
    let l = p.limits();
    match f {
        Field::Capacity if nominal => {
            let mut c = p.capacity.max(100);
            ui.add(egui::Slider::new(&mut c, 100..=50000).logarithmic(true).step_by(100.0).suffix(" mAh"));
            p.capacity = c;
        }
        Field::Capacity => off_slider(ui, &mut p.capacity, 2000, 100..=50000, 100.0, " mAh", true),
        Field::CCurrent => {
            let mut c = p.charge_current;
            if ui.add(egui::Slider::new(&mut c, l.charge_current.0..=l.charge_current.1).step_by(10.0).suffix(" mA")).changed() {
                p.set_charge_current(c);
            }
        }
        Field::DCurrent => {
            let mut d = p.discharge_current;
            if ui.add(egui::Slider::new(&mut d, l.discharge_current.0..=l.discharge_current.1).step_by(10.0).suffix(" mA")).changed() {
                p.set_discharge_current(d);
            }
        }
        Field::ChargeEnd => {
            ui.add(egui::Slider::new(&mut p.charge_end_v, l.charge_end_v.0..=l.charge_end_v.1).step_by(10.0).suffix(" mV"));
        }
        Field::CutV => {
            ui.add(egui::Slider::new(&mut p.discharge_end_v, l.discharge_end_v.0..=l.discharge_end_v.1).step_by(10.0).suffix(" mV"));
        }
        Field::Termination => {
            let def = (p.charge_current / 10).max(10);
            off_slider(ui, &mut p.charge_end_current, def, 10..=p.charge_current.max(10), 10.0, " mA", false);
        }
        Field::DReduce => {
            let def = (p.discharge_current / 2).max(10);
            off_slider(ui, &mut p.discharge_end_current, def, 10..=p.discharge_current.max(10), 10.0, " mA", false);
        }
        Field::DeltaPeak => {
            ui.add(egui::Slider::new(&mut p.peak_sense_mv, 0..=20).suffix(" mV").custom_formatter(|v, _| {
                if v == 0.0 {
                    "0dV".into()
                } else {
                    format!("{v:.0}")
                }
            }));
        }
        Field::Trickle => off_slider(ui, &mut p.trickle_ma, 50, 10..=300, 10.0, " mA", false),
        Field::CRest => {
            ui.add(egui::Slider::new(&mut p.rest_min, 0..=240).suffix(" min"));
        }
        Field::DRest => {
            ui.add(egui::Slider::new(&mut p.d_rest_min, 0..=240).suffix(" min"));
        }
        Field::CycleCount => {
            ui.add(egui::Slider::new(&mut p.cycle_count, 1..=99));
        }
        Field::CycleMode => {
            let mut cm = p.cycle_mode;
            egui::ComboBox::from_id_salt("cmode")
                .width(ui.available_width())
                .selected_text(CYCLE_MODES[p.cycle_mode.min(3) as usize])
                .show_ui(ui, |ui| {
                    for (k, n) in CYCLE_MODES.iter().enumerate() {
                        ui.selectable_value(&mut cm, k as u8, *n);
                    }
                })
                .response
                .on_hover_text("C = charge, D = discharge");
            p.cycle_mode = cm;
        }
        Field::Restart => {
            let lo = l.restart_v.0;
            let hi = l.restart_v.1.max(lo);
            off_slider(ui, &mut p.restart_v, protocol::RST_VOL_DEF[ty as usize].clamp(lo, hi), lo..=hi, 10.0, " mV", false);
        }
        Field::CutTemp => {
            let mut ct = p.cut_temp_c as u16;
            off_slider(ui, &mut ct, 45, 20..=70, 1.0, " °C", false);
            p.cut_temp_c = ct as u8;
        }
        Field::CutTime => off_slider(ui, &mut p.cut_time_min, 600, 1..=1440, 1.0, " min", true),
        Field::Note => {
            let r = ui.add(egui::TextEdit::singleline(&mut s.note).desired_width(f32::INFINITY));
            if focus {
                r.request_focus();
            }
            return r.lost_focus();
        }
    }
    false
}

/// The program editor: the name as the title, battery type and mode under it, then every
/// setting as a "label … value" row in two columns (the charger's own terms). A click on a row
/// opens it with its slider; a click elsewhere closes it. Returns true when something changed.
fn program_editor(ui: &mut egui::Ui, saved: &mut Saved, safety: &SafetySettings, open: &mut Option<Field>) -> bool {
    let before = saved.clone();
    let mut commit = false;

    // The name as the title, typed in place.
    let bg = ui.painter().add(egui::Shape::Noop);
    let name = ui
        .add(
            egui::TextEdit::singleline(&mut saved.name)
                .font(semibold(22.0))
                .frame(false)
                .margin(egui::Margin::ZERO)
                .desired_width(f32::INFINITY),
        )
        .on_hover_text("Your name for this program – click to change it");
    if name.hovered() || name.has_focus() {
        ui.painter().set(bg, egui::Shape::rect_filled(name.rect.expand2(Vec2::new(8.0, 4.0)), 6.0, FIELD));
    }
    commit |= name.lost_focus();
    ui.add_space(6.0);

    let p = &mut saved.program;
    let ty = p.batt_type.min(protocol::MAX_TYPE);
    let mut hint_below = None;
    ui.horizontal_top(|ui| {
        let mut t = p.batt_type;
        egui::ComboBox::from_id_salt("btype")
            .width(120.0)
            .selected_text(p.type_name())
            .show_ui(ui, |ui| {
                for (k, n) in TYPE_NAMES.iter().enumerate() {
                    ui.selectable_value(&mut t, k as u8, *n).on_hover_text(protocol::TYPE_HELP[k]);
                }
            })
            .response
            .on_hover_text(format!("Battery type. {}", protocol::TYPE_HELP[ty as usize]));
        if t != p.batt_type {
            p.set_type(t);
        }
        let mut nm = p.mode;
        egui::ComboBox::from_id_salt("bmode")
            .width(120.0)
            .selected_text(p.mode_name())
            .show_ui(ui, |ui| {
                for (k, n) in protocol::mode_names(p.batt_type).iter().enumerate() {
                    if protocol::mode_allowed(p.batt_type, k as u8) {
                        ui.selectable_value(&mut nm, k as u8, *n).on_hover_text(protocol::mode_help(p.batt_type, k as u8));
                    }
                }
            })
            .response
            .on_hover_text(format!("Mode. {}", protocol::mode_help(p.batt_type, p.mode)));
        if nm != p.mode {
            p.set_mode(nm);
        }
        ui.add_space(4.0);
        // The hint next to the menus when it fits, else under them.
        let hint = RichText::new("click a value to change it").color(MUTED);
        let hint_w = ui.fonts(|f| f.layout_no_wrap(hint.text().to_owned(), egui::FontId::proportional(14.0), MUTED).size().x);
        if ui.available_width() >= hint_w {
            ui.vertical(|ui| {
                ui.add_space(3.0);
                ui.label(hint);
            });
        } else {
            hint_below = Some(hint);
        }
    });
    if let Some(hint) = hint_below {
        ui.label(hint);
    }

    if let Some(o) = saved.origin.as_mut() {
        ui.add_space(8.0);
        if o.checked {
            ui.label(RichText::new(format!("from community database (cell {}, shared by {}) – checked", o.cell, o.by)).size(12.0).color(MUTED));
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("⚠ from community database – unchecked").color(WARN));
                if link(ui, "Mark as checked", ACCENT).clicked() {
                    o.checked = true;
                    commit = true;
                }
            });
            ui.add(
                egui::Label::new(
                    RichText::new(format!("Cell {}, shared by {}. Compare every value with the label on the cell before you mark it as checked.", o.cell, o.by))
                        .size(12.0)
                        .color(MUTED),
                )
                .wrap(),
            );
        }
    }
    ui.add_space(12.0);

    // The rows. Every value box the same width; the slider takes the rest of the column.
    const VALUE_W: f32 = 80.0;
    let list = fields(&saved.program);
    if open.map_or(false, |f| !list.contains(&f)) {
        *open = None;
    }
    let was = *open;
    // The row that was open a frame ago: a row just opened gets the keyboard (the note).
    let key = egui::Id::new("editor_open_before");
    let before_open = ui.data(|d| d.get_temp::<Option<Field>>(key)).flatten();
    ui.data_mut(|d| d.insert_temp(key, was));
    let just_opened = was.is_some() && before_open != was;
    let mut clicked: Option<Field> = None;
    let mut open_rect: Option<egui::Rect> = None;
    in_columns(ui, &list, |ui, &f| {
        let is_open = was == Some(f);
        let (label, help) = field_label(f, &saved.program);
        let value = field_value(f, saved);
        let color = if is_open { ACCENT } else { TEXT };
        let id = egui::Id::new(("setting", f));
        let hot = ui.ctx().read_response(id).map_or(false, |r| r.hovered());
        let head = value_line(ui, label, &value, if hot { ACCENT } else { color }, 40.0, Some(id)).on_hover_text(help);
        if head.clicked() {
            clicked = Some(f);
        }
        if is_open {
            ui.spacing_mut().interact_size.x = VALUE_W;
            ui.spacing_mut().slider_width = (ui.available_width() - VALUE_W - ui.spacing().item_spacing.x).max(60.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            commit |= field_edit(ui, f, saved, just_opened && f == Field::Note);
            ui.add_space(12.0);
        }
        let r = ui.min_rect();
        ui.painter().hline(r.x_range(), r.bottom(), Stroke::new(1.0_f32, LINE));
        if is_open {
            open_rect = Some(r);
        }
    });

    // A press anywhere else in the window (not in a menu or window on top) closes the open row.
    let press = ui.input(|i| if i.pointer.primary_pressed() { i.pointer.press_origin() } else { None });
    let elsewhere = match (open_rect, press) {
        (Some(r), Some(pos)) => !r.contains(pos) && ui.ctx().layer_id_at(pos).map_or(true, |l| l.order == egui::Order::Background),
        _ => false,
    };
    if let Some(f) = clicked {
        *open = if was == Some(f) { None } else { Some(f) };
    } else if elsewhere {
        *open = None;
    }
    // The note is saved when its row closes (or its field is left).
    if was == Some(Field::Note) && *open != Some(Field::Note) {
        commit = true;
    }

    saved.program.clamp();
    let w = safety::check_program(&saved.program, None, safety);
    if !w.is_empty() {
        ui.add_space(10.0);
        warning_lines(ui, &w);
    }
    commit || saved.program != before.program
}

/// A setting that can be OFF (stored as 0): a tick box and a slider, the same total width as
/// the other rows so the right edges line up.
fn off_slider(
    ui: &mut egui::Ui,
    value: &mut u16,
    on_value: u16,
    range: std::ops::RangeInclusive<u16>,
    step: f64,
    suffix: &str,
    log: bool,
) {
    ui.horizontal(|ui| {
        let full = ui.spacing().slider_width;
        let mut on = *value != 0;
        let cb = ui.checkbox(&mut on, "").on_hover_text("Tick to switch this on; unticked = OFF");
        if cb.changed() {
            *value = if on { on_value.clamp(*range.start(), *range.end()) } else { 0 };
        }
        ui.spacing_mut().slider_width = (full - cb.rect.width() - ui.spacing().item_spacing.x).max(40.0);
        if on {
            ui.add(egui::Slider::new(value, range).step_by(step).logarithmic(log).suffix(suffix));
        } else {
            let mut dummy = *range.start();
            ui.add_enabled(false, egui::Slider::new(&mut dummy, range).custom_formatter(|_, _| "OFF".into()));
        }
    });
}

/// Every setting of a program, in the charger's terms (OFF where 0 means off).
fn program_rows(p: &Program) -> Vec<(&'static str, String)> {
    use protocol::{has_peak, is_li, MODE_CHARGE, MODE_DISCHARGE, MODE_STORAGE};
    let off = |v: u32, unit: &str| if v == 0 { "OFF".to_string() } else { format!("{v} {unit}") };
    let a = |ma: u16| format!("{:.2} A", ma as f32 / 1000.0);
    let v = |mv: u16| format!("{:.2} V", mv as f32 / 1000.0);
    let storage = is_li(p.batt_type) && p.mode == MODE_STORAGE;
    let charges = p.mode != MODE_DISCHARGE;
    let discharges = p.mode != MODE_CHARGE;
    let mut r = vec![("Battery type", p.type_name().to_string()), ("Mode", p.mode_name().to_string()), ("Capacity", off(p.capacity as u32, "mAh"))];
    if charges {
        r.push(("C.Current", a(p.charge_current)));
        r.push((if storage { "Storage voltage" } else { "Target voltage" }, v(p.charge_end_v)));
        if has_peak(p.batt_type) {
            r.push(("Delta peak", if p.peak_sense_mv == 0 { "0dV".into() } else { format!("{} mV", p.peak_sense_mv) }));
            r.push(("Trickle", off(p.trickle_ma as u32, "mA")));
        } else {
            r.push(("Termination", off(p.charge_end_current as u32, "mA")));
        }
        r.push(("Restart voltage", if p.restart_v == 0 { "OFF".into() } else { v(p.restart_v) }));
    }
    if discharges {
        r.push(("D.Current", a(p.discharge_current)));
        if !storage {
            r.push(("Cut voltage", v(p.discharge_end_v)));
        }
        r.push(("D.Reduce", off(p.discharge_end_current as u32, "mA")));
    }
    if p.mode != MODE_CHARGE && p.mode != MODE_DISCHARGE && !storage {
        r.push(("C.Resting", format!("{} min", p.rest_min)));
    }
    if discharges && !storage {
        r.push(("D.Resting", format!("{} min", p.d_rest_min)));
    }
    if p.mode == MODE_CYCLE {
        r.push(("Cycle count", p.cycle_count.to_string()));
        r.push(("Cycle mode", CYCLE_MODES[p.cycle_mode.min(3) as usize].to_string()));
    }
    r.push(("Cut temperature", off(p.cut_temp_c as u32, "°C")));
    r.push(("Cut time", off(p.cut_time_min as u32, "min")));
    r
}

/// One step of the process: a run of samples with the same state.
struct Phase {
    state: u8,
    count: u8,
    t0: f32,
    t1: f32,
    v0: f32,
    v1: f32,
    mah: f32,
    tmax: f32,
}

fn phases(h: &[Sample]) -> Vec<Phase> {
    let mut out: Vec<Phase> = Vec::new();
    for s in h {
        match out.last_mut() {
            Some(p) if p.state == s.state && p.count == s.count => {
                p.t1 = s.t;
                p.v1 = s.mv;
                p.mah = s.mah;
                p.tmax = p.tmax.max(s.temp);
            }
            _ => out.push(Phase { state: s.state, count: s.count, t0: s.t, t1: s.t, v0: s.mv, v1: s.mv, mah: s.mah, tmax: s.temp }),
        }
    }
    out
}

fn phase_name(state: u8) -> &'static str {
    match state {
        1 => "Charge",
        2 => "Discharge",
        3 => "Rest",
        4 => "Done",
        _ => "—",
    }
}

fn phase_color(state: u8) -> Color32 {
    match state {
        1 => Color32::from_rgb(60, 170, 90),
        2 => C_CUR,
        3 => MUTED,
        4 => C_CAP,
        _ => DASH_ADD,
    }
}

fn detail_phases(ui: &mut egui::Ui, h: &[Sample]) {
    let ph = phases(h);
    if ph.is_empty() {
        ui.label(RichText::new("No steps yet. They appear as soon as the slot is busy.").color(MUTED));
        return;
    }
    let hms = |s: f32| {
        let s = s.max(0.0) as u32;
        format!("{:02}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
    };
    // Fixed widths and tabular digits: the live last row does not move the columns.
    let f = egui::FontId::proportional(14.0);
    let fg = ui.visuals().text_color();
    let tw = |t: &str| tabular(ui, t, f.clone(), fg).1;
    let (w_time, w_volt, w_cap, w_temp) = (tw("00:00:00"), tw("0.000 → 0.000 V"), tw("00000 mAh"), tw("00.0 °C"));
    egui::ScrollArea::vertical().id_salt("phases").max_height(150.0).stick_to_bottom(true).show(ui, |ui| {
        egui::Grid::new("phases").num_columns(8).spacing([18.0, 4.0]).striped(true).show(ui, |ui| {
            for t in ["#", "Step", "Cycle", "Start", "Duration", "Voltage", "Capacity", "Max temp"] {
                ui.label(RichText::new(t).strong());
            }
            ui.end_row();
            let n = ph.len();
            for (k, p) in ph.iter().enumerate() {
                let now = k + 1 == n;
                ui.label(format!("{}", k + 1));
                let name = if now && p.state != 4 { format!("{} (now)", phase_name(p.state)) } else { phase_name(p.state).to_string() };
                ui.label(RichText::new(name).color(phase_color(p.state)).strong());
                ui.label(if p.count > 0 { p.count.to_string() } else { "—".into() });
                let hover = egui::Sense::hover();
                value(ui, &hms(p.t0), f.clone(), fg, w_time, false, hover);
                value(ui, &hms(p.t1 - p.t0 + 1.0), f.clone(), fg, w_time, false, hover);
                value(ui, &format!("{:.3} → {:.3} V", p.v0 / 1000.0, p.v1 / 1000.0), f.clone(), C_VOLT, w_volt, false, hover);
                let cap = if p.state == 1 || p.state == 2 { format!("{:.0} mAh", p.mah) } else { "—".into() };
                value(ui, &cap, f.clone(), C_CAP, w_cap, false, hover);
                value(ui, &format!("{:.1} °C", p.tmax), f.clone(), C_TEMP, w_temp, false, hover);
                ui.end_row();
            }
        });
    });
}

fn draw_plot(ui: &mut egui::Ui, hist: &[Sample], show: [bool; 4], size: Vec2, bands: bool) -> egui::Response {
    let size = Vec2::new(size.x.max(50.0), size.y.max(40.0));
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 8.0, BG);
    let plot = rect.shrink2(Vec2::new(42.0, 10.0)).translate(Vec2::new(4.0, -4.0));
    let grid = Stroke::new(1.0_f32, LINE);
    for k in 0..=4 {
        let y = plot.top() + plot.height() * k as f32 / 4.0;
        painter.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], grid);
    }
    if hist.len() < 2 {
        painter.text(
            plot.center(),
            egui::Align2::CENTER_CENTER,
            "No readings yet",
            egui::FontId::proportional(14.0),
            DASH_ADD,
        );
        return resp;
    }
    let t_max = hist.last().unwrap().t.max(1.0);
    if bands {
        // Background band per step: green charge, blue discharge, grey rest.
        for p in phases(hist) {
            let x0 = plot.left() + plot.width() * p.t0 / t_max;
            let x1 = plot.left() + plot.width() * (p.t1 + 1.0).min(t_max) / t_max;
            let r = egui::Rect::from_x_y_ranges(x0..=x1.max(x0 + 1.0), plot.top()..=plot.bottom());
            painter.rect_filled(r, 0.0, phase_color(p.state).linear_multiply(0.035));
        }
    }
    let first = show.iter().position(|&s| s);
    let step = (hist.len() / plot.width().max(1.0) as usize).max(1);
    let series: [(fn(&Sample) -> f32, Color32); 4] = [
        (|s| s.mv, C_VOLT),
        (|s| s.ma, C_CUR),
        (|s| s.mah, C_CAP),
        (|s| s.temp, C_TEMP),
    ];
    for (k, (f, col)) in series.iter().enumerate() {
        if !show[k] {
            continue;
        }
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for s in hist {
            lo = lo.min(f(s));
            hi = hi.max(f(s));
        }
        if hi - lo < 1.0 {
            hi += 0.5;
            lo -= 0.5;
        }
        let pad = (hi - lo) * 0.08;
        let (mut lo, hi) = (lo - pad, hi + pad);
        if k == 1 || k == 2 {
            lo = lo.max(0.0); // current and capacity are never negative
        }
        let pts: Vec<Pos2> = hist
            .iter()
            .step_by(step)
            .map(|s| {
                Pos2::new(
                    plot.left() + plot.width() * s.t / t_max,
                    plot.bottom() - plot.height() * (f(s) - lo) / (hi - lo),
                )
            })
            .collect();
        painter.add(egui::Shape::line(pts, Stroke::new(1.6_f32, *col)));
        if Some(k) == first {
            for j in 0..=4 {
                let v = lo + (hi - lo) * (1.0 - j as f32 / 4.0);
                let y = plot.top() + plot.height() * j as f32 / 4.0;
                let label = match k {
                    0 => format!("{:.2}V", v / 1000.0),
                    1 => format!("{:.2}A", v / 1000.0),
                    2 => format!("{v:.0}"),
                    _ => format!("{v:.1}°"),
                };
                // Right-aligned against the plot, tabular digits.
                let c = col.linear_multiply(0.8);
                let (g, gw) = tabular(ui, &label, egui::FontId::proportional(11.0), c);
                painter.galley(Pos2::new(plot.left() - 6.0 - gw, y - g.size().y / 2.0), g, c);
            }
        }
    }
    let mins = t_max / 60.0;
    painter.text(
        Pos2::new(plot.right(), rect.bottom() - 2.0),
        egui::Align2::RIGHT_BOTTOM,
        format!("{mins:.0} min"),
        egui::FontId::proportional(11.0),
        MUTED,
    );
    resp
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_events(ctx);

        // Dropped photos: for the Claude window when it is open, else for the share window when
        // it takes photos, else for Claude (the window opens with them).
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() && !self.rec_is_open() && self.share_wants_photos() {
            self.share_add_photos(ctx, dropped);
        } else if !dropped.is_empty() {
            self.rec_add_photos(ctx, dropped);
        }

        self.db_poll(ctx);
        self.db_cached_once();
        if self.tab == Tab::Database && !self.db.opened {
            self.db_refresh(ctx);
            self.share_check(ctx);
        }
        self.share_poll(ctx);
        self.lib_photos_poll(ctx);
        self.rec_poll(ctx);
        self.pick_poll(ctx);

        self.top_bar(ctx);
        self.demo_bar(ctx);
        self.alarm_bar(ctx);

        if let Some((msg, until)) = self.toast.clone() {
            if ctx.input(|i| i.time) < until {
                egui::TopBottomPanel::bottom("toast")
                    .show_separator_line(false)
                    .frame(egui::Frame::NONE.fill(SURFACE).inner_margin(egui::Margin::symmetric(24, 8)))
                    .show(ctx, |ui| {
                        ui.label(RichText::new(msg).color(ACCENT));
                    });
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            } else {
                self.toast = None;
            }
        }
        if self.show_log {
            egui::TopBottomPanel::bottom("log")
                .resizable(true)
                .default_height(140.0)
                .frame(egui::Frame::NONE.fill(SURFACE).inner_margin(egui::Margin::symmetric(24, 8)))
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
                        for l in &self.log {
                            ui.label(RichText::new(l).monospace().small());
                        }
                    });
                });
        }

        if self.tab == Tab::Programs {
            self.library_panel(ctx);
            self.slots_column(ctx);
        }
        if self.tab == Tab::Database {
            self.db_list_panel(ctx);
        }
        let margin = match self.tab {
            Tab::Programs | Tab::Database => egui::Margin { left: 32, right: 32, top: 16, bottom: 16 },
            _ => egui::Margin::symmetric(24, 12),
        };
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(BG).inner_margin(margin)).show(ctx, |ui| match self.tab {
            Tab::Monitor => self.monitor(ui),
            Tab::Programs => self.programs(ui),
            Tab::Database => self.db_detail(ui),
            Tab::Charger => self.charger(ui),
        });
        self.confirm_window(ctx);
        self.firmware_window(ctx);
        self.flash_window(ctx);
        self.db_windows(ctx);
        self.share_window(ctx);
        self.lib_photo_window(ctx);
        self.rec_window(ctx);
        self.rec_photo_window(ctx);

        // --screenshot <file>: draw ~120 frames, save the picture, quit.
        if let Some(path) = self.shot_path.clone() {
            self.frames += 1;
            ctx.request_repaint();
            // With Bluetooth on, give it time to find the charger first (~15 s).
            let bt_ready = !self.bt_on || ctx.input(|i| i.time) >= 20.0;
            if self.frames >= 120 && bt_ready && !self.shot_requested {
                self.shot_requested = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
            }
            let shot = ctx.input(|i| {
                i.raw.events.iter().find_map(|e| match e {
                    egui::Event::Screenshot { image, .. } => Some(image.clone()),
                    _ => None,
                })
            });
            if let Some(img) = shot {
                if let Some(dir) = path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let [w, h] = img.size;
                let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
                if let Some(buf) = image::RgbaImage::from_raw(w as u32, h as u32, bytes) {
                    if let Err(e) = buf.save(&path) {
                        eprintln!("screenshot failed: {e}");
                    }
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }
}
