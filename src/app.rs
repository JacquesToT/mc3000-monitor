use crate::claude::{self, CellReading};
use crate::library::{AppSettings, Library, Saved};
use crate::protocol::{self, ChargerSettings, Program, Status, CYCLE_MODES, MODE_CYCLE, TYPE_NAMES};
use crate::safety::{self, SafetySettings, Warning, WarningKind};
use crate::usb::{self, Cmd, Ev, LinkKind};
use eframe::egui::{self, Color32, Pos2, RichText, Stroke, Vec2};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

mod dbtab;
mod libphoto;
mod share;

const ACCENT: Color32 = Color32::from_rgb(255, 140, 40);
const C_VOLT: Color32 = Color32::from_rgb(255, 210, 70);
const C_CUR: Color32 = Color32::from_rgb(90, 200, 255);
const C_CAP: Color32 = Color32::from_rgb(110, 220, 120);
const C_TEMP: Color32 = Color32::from_rgb(255, 90, 90);
const WARN: Color32 = Color32::from_rgb(255, 170, 50);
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

enum PhotoMsg {
    Done(Result<CellReading, String>),
}

pub struct App {
    tab: Tab,
    tx: Sender<Cmd>,
    rx: Receiver<Ev>,
    connected: bool,
    ble: Option<String>,
    bt_on: bool,
    running: bool,
    idle_reads: u32,
    slots: [Slot; 4],
    lib: Library,
    selected: Option<usize>,
    /// Words the library list is filtered on (name, battery type, mode, note).
    lib_filter: String,
    db: dbtab::DbState,
    /// GitHub sign-in and the share / edit / delete window for the cell database.
    share: share::ShareState,
    libphoto: libphoto::LibPhotos,
    log: Vec<String>,
    toast: Option<(String, f64)>,
    show_log: bool,
    // Claude photo reader
    api_key: String,
    key_saved: bool,
    model: String,
    photo: Option<PathBuf>,
    photo_busy: bool,
    photo_rx: Option<Receiver<PhotoMsg>>,
    reading: Option<CellReading>,
    photo_error: Option<String>,
    // Charger settings (Bluetooth)
    settings: Option<ChargerSettings>,
    settings_edit: ChargerSettings,
    version: Option<(String, String)>,
    confirm_reset: Option<usize>,
    confirm: Option<Confirm>,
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
    // --screenshot
    shot_path: Option<PathBuf>,
    frames: u32,
    shot_requested: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, shot_path: Option<PathBuf>) -> Self {
        let mut style = (*cc.egui_ctx.style()).clone();
        style.visuals = egui::Visuals::dark();
        style.visuals.selection.bg_fill = ACCENT.linear_multiply(0.6);
        style.visuals.hyperlink_color = ACCENT;
        style.spacing.item_spacing = Vec2::new(8.0, 6.0);
        style.spacing.button_padding = Vec2::new(10.0, 4.0);
        cc.egui_ctx.set_style(style);

        let (ctx_tx, worker_rx) = channel();
        let (worker_tx, ctx_rx) = channel();
        usb::spawn(worker_rx, worker_tx, cc.egui_ctx.clone());
        // Bluetooth on at start: asked for, or the automatic search (not for screenshots; on macOS
        // only inside the app bundle, where Bluetooth is allowed).
        #[cfg(target_os = "macos")]
        let bt_allowed = crate::macapp::in_bundle();
        #[cfg(not(target_os = "macos"))]
        let bt_allowed = true;
        let bt_start = std::env::args().any(|a| a == "--bluetooth")
            || (shot_path.is_none() && bt_allowed && crate::library::auto_bluetooth());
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
            connected: false,
            ble: None,
            bt_on: bt_start,
            running: false,
            idle_reads: 0,
            slots: Default::default(),
            lib,
            selected,
            lib_filter: String::new(),
            db: Default::default(),
            share: Default::default(),
            libphoto: Default::default(),
            log: Vec::new(),
            toast: None,
            show_log: false,
            key_saved: key.is_some(),
            api_key: key.unwrap_or_default(),
            model: claude::DEFAULT_MODEL.to_string(),
            photo: None,
            photo_busy: false,
            photo_rx: None,
            reading: None,
            photo_error: None,
            settings: None,
            settings_edit: ChargerSettings::default(),
            version: None,
            confirm_reset: None,
            confirm: None,
            app_settings: AppSettings::load(),
            alarms: Default::default(),
            auto_stopped: false,
            detail: std::env::args().position(|a| a == "--slot").and_then(|k| std::env::args().nth(k + 1)).and_then(|v| v.parse::<usize>().ok()).filter(|v| (1..=4).contains(v)).map(|v| v - 1),
            fw_latest: crate::firmware::Latest::known(),
            fw_rx: None,
            fw_error: None,
            shot_path,
            frames: 0,
            shot_requested: false,
        };
        a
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
                    self.say(ctx, "Bluetooth connected");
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
                        self.say(ctx, "Connection to the charger lost");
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
        if let Some(rx) = &self.photo_rx {
            if let Ok(PhotoMsg::Done(r)) = rx.try_recv() {
                self.photo_busy = false;
                self.photo_rx = None;
                match r {
                    Ok(reading) => {
                        self.reading = Some(reading);
                        self.photo_error = None;
                    }
                    Err(e) => self.photo_error = Some(e),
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
            .frame(egui::Frame::default().fill(Color32::from_rgb(150, 40, 40)).inner_margin(egui::Margin::symmetric(10, 8)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        for l in &lines {
                            ui.add(egui::Label::new(RichText::new(format!("⚠ {l}")).strong().color(Color32::WHITE)).wrap());
                        }
                        if self.auto_stopped {
                            ui.label(RichText::new("All slots were stopped.").color(Color32::WHITE));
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

    /// The text of the big start button: which slots start with which program, one line per
    /// program.
    fn start_label(&self) -> String {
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
            return "▶  Start – no cell in the charger".into();
        }
        let lines: Vec<String> = groups
            .iter()
            .enumerate()
            .map(|(k, (name, slots))| {
                let n: Vec<String> = slots.iter().map(|i| (i + 1).to_string()).collect();
                let list = match n.split_last() {
                    Some((last, rest)) if !rest.is_empty() => format!("{} & {last}", rest.join(", ")),
                    _ => n.concat(),
                };
                format!("{} {list} with: {name}", if k == 0 { "▶  Start" } else { "      and" })
            })
            .collect();
        lines.join("\n")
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
                    ui.label(RichText::new(text).monospace());
                    warning_lines(ui, warnings);
                    for n in notes {
                        ui.add(egui::Label::new(RichText::new(format!("⚠ {n}")).size(12.5).color(WARN)).wrap());
                    }
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let fill = if danger { Color32::from_rgb(190, 60, 60) } else { Color32::from_rgb(40, 150, 80) };
                    if ui.add(egui::Button::new(RichText::new(ok_label).color(Color32::WHITE)).fill(fill)).clicked() {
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
        egui::TopBottomPanel::top("top")
            .frame(egui::Frame::default().fill(Color32::from_rgb(28, 30, 34)).inner_margin(10.0))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("MC3000").size(22.0).strong().color(ACCENT));
                    ui.label(RichText::new("Monitor").size(22.0));
                    ui.add_space(16.0);
                    let (dot, txt) = if self.connected {
                        (Color32::from_rgb(80, 210, 100), "USB connected".to_string())
                    } else if let Some(n) = &self.ble {
                        (Color32::from_rgb(70, 150, 255), format!("Bluetooth: {n}"))
                    } else if self.bt_on {
                        (Color32::from_rgb(200, 160, 60), "Searching via USB and Bluetooth…".to_string())
                    } else {
                        (Color32::from_rgb(200, 70, 70), "No charger".to_string())
                    };
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
                    ui.painter().circle_filled(r.center(), 5.5, dot);
                    ui.label(txt);
                    if ui
                        .checkbox(&mut self.bt_on, "Bluetooth")
                        .on_hover_text("Look for the charger via Bluetooth when there is no USB cable (automatically at start-up while this is ticked). Over Bluetooth you can watch, send programs and start.")
                        .changed()
                    {
                        crate::library::set_auto_bluetooth(self.bt_on);
                        self.app_settings.auto_bluetooth = self.bt_on;
                        #[cfg(target_os = "macos")]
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
                    ui.add_space(24.0);
                    for (t, name) in [(Tab::Monitor, "Monitor"), (Tab::Programs, "Programs"), (Tab::Database, "Community"), (Tab::Charger, "Charger")] {
                        let sel = self.tab == t;
                        let b = egui::Button::new(RichText::new(name).size(15.0))
                            .fill(if sel { ACCENT.linear_multiply(0.35) } else { Color32::TRANSPARENT })
                            .min_size(Vec2::new(110.0, 30.0));
                        if ui.add(b).clicked() {
                            if t == Tab::Monitor && self.tab == Tab::Monitor {
                                self.detail = None;
                            }
                            self.tab = t;
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (label, fill) = if self.running {
                            ("■  Stop", Color32::from_rgb(190, 60, 60))
                        } else {
                            ("▶  Start", Color32::from_rgb(40, 150, 80))
                        };
                        let b = egui::Button::new(RichText::new(label).size(16.0).strong().color(Color32::WHITE))
                            .fill(fill)
                            .min_size(Vec2::new(120.0, 32.0));
                        if ui.add(b).on_hover_text("Start or stop all slots").clicked() {
                            if self.running {
                                self.stop(ctx);
                            } else {
                                self.request_start(ctx, None, false);
                            }
                        }
                        if self.running {
                            ui.label(RichText::new("Running…").color(ACCENT));
                        }
                    });
                });
            });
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
                    ui.label(RichText::new("Maintenance").size(17.0).strong());
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Factory reset puts every setting and slot program back to the factory values. Calibration reset removes your own voltage/current calibration.")
                            .color(Color32::GRAY),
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
                    ui.label(RichText::new("Error messages").size(17.0).strong());
                    ui.add_space(6.0);
                    egui::Grid::new("errors").num_columns(2).spacing([12.0, 6.0]).striped(true).show(ui, |ui| {
                        for (name, help) in protocol::ERRORS.iter().zip(protocol::ERROR_HELP.iter()) {
                            ui.label(RichText::new(*name).monospace().color(C_TEMP));
                            ui.add(egui::Label::new(RichText::new(*help).color(Color32::LIGHT_GRAY)).wrap());
                            ui.end_row();
                        }
                    });
                });
                ui.add_space(8.0);
                card(ui, |ui| {
                    ui.label(RichText::new("Battery voltages (V)").size(17.0).strong());
                    ui.add_space(6.0);
                    egui::Grid::new("volts").striped(true).spacing([14.0, 4.0]).show(ui, |ui| {
                        for (r, row) in VOLT_TABLE.iter().enumerate() {
                            for (k, cell) in row.iter().enumerate() {
                                let t = RichText::new(*cell);
                                ui.label(if r == 0 { t.strong() } else if k == 0 { t.color(Color32::LIGHT_GRAY) } else { t.monospace() });
                            }
                            ui.end_row();
                        }
                    });
                });
                ui.add_space(8.0);
                card(ui, |ui| {
                    ui.label(RichText::new("Only on the charger itself").size(17.0).strong());
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("The charger does not share these settings over USB or Bluetooth; set them in its SETUP menu:")
                            .color(Color32::GRAY),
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
                        let b = egui::Button::new(RichText::new("Reset").color(Color32::WHITE)).fill(Color32::from_rgb(190, 60, 60));
                        if ui.add(b).clicked() {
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
        ui.label(RichText::new("Safety").size(17.0).strong());
        ui.add_space(6.0);
        let s = &mut self.app_settings.safety;
        let mut changed = false;
        let field_w = (ui.available_width() - 150.0 - 12.0).max(160.0);
        ui.spacing_mut().slider_width = field_w - 92.0 - ui.spacing().item_spacing.x;
        egui::Grid::new("safety").num_columns(2).spacing([12.0, 8.0]).min_col_width(150.0).show(ui, |ui| {
            ui.label(RichText::new("Alarm temperature").color(Color32::LIGHT_GRAY))
                .on_hover_text("A running slot raises an alarm above this temperature, and programs with a higher cut temperature get a warning");
            changed |= ui.add(egui::Slider::new(&mut s.alarm_temp_c, 40..=70).suffix(" °C")).changed();
            ui.end_row();
            ui.label(RichText::new("Maximum charge rate").color(Color32::LIGHT_GRAY))
                .on_hover_text("Programs with a charge or discharge current above this many C of the capacity get a warning");
            changed |= ui.add(egui::Slider::new(&mut s.max_c_rate, 0.5..=3.0).step_by(0.1).fixed_decimals(1).suffix(" C")).changed();
            ui.end_row();
        });
        ui.add_space(4.0);
        changed |= ui.checkbox(&mut s.auto_stop, "Stop all slots automatically on a temperature or voltage alarm").changed();
        ui.label(
            RichText::new("This stops all four slots, not just the one with the alarm. It only works while this Mac is awake and connected to the charger.")
                .small()
                .color(Color32::GRAY),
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
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(crate::firmware::fetch_latest());
            ctx.request_repaint();
        });
        self.fw_rx = Some(rx);
        self.fw_error = None;
    }

    fn firmware_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        use crate::firmware::{hundredths, open_url, MIN_FOR_SETTINGS};
        ui.horizontal(|ui| {
            ui.label(RichText::new("Device & firmware").size(17.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let busy = self.fw_rx.is_some();
                let txt = if busy { "Checking…" } else { "⟲ Check firmware" };
                if ui
                    .add_enabled(!busy, egui::Button::new(txt))
                    .on_hover_text("Reads the version from the charger and the newest version from skyrc.com")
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
        let latest = &self.fw_latest;
        let src = if latest.online { "skyrc.com" } else { "known on 7 Dec 2026" };
        egui::Grid::new("device").num_columns(2).spacing([12.0, 6.0]).min_col_width(150.0).show(ui, |ui| {
            for (k, v) in [
                ("Connection", conn),
                ("Firmware in charger", if fw == "—" { fw.clone() } else { format!("V{fw}") }),
                ("Hardware version", hw),
                ("Newest firmware", format!("V{}  ({src})", latest.version)),
            ] {
                ui.label(RichText::new(k).color(Color32::LIGHT_GRAY));
                ui.label(RichText::new(v).monospace());
                ui.end_row();
            }
        });
        ui.add_space(6.0);
        if let Some(e) = &self.fw_error {
            ui.label(RichText::new(format!("{e} – showing the last known version.")).color(Color32::GRAY));
        }
        let have = self.version.as_ref().and_then(|(f, _)| hundredths(f));
        let newest = hundredths(&latest.version);
        match (have, newest) {
            (None, _) => {
                ui.label(RichText::new("Connect the charger and click Check firmware to read its version.").color(Color32::GRAY));
            }
            (Some(h), Some(n)) if h >= n => {
                ui.label(RichText::new("✔ The charger's firmware is up to date.").color(C_CAP).strong());
            }
            (Some(_), _) => {
                ui.label(RichText::new(format!("⬆ Update available: V{}", latest.version)).color(ACCENT).strong());
                ui.label(
                    RichText::new(
                        "Update with SkyRC's own MC3000 Firmware Update tool: connect the charger with USB, close this app, \
                         run the tool and follow its steps. This app does not write firmware itself.",
                    )
                    .color(Color32::LIGHT_GRAY),
                );
                if have.map_or(false, |h| h < hundredths(MIN_FOR_SETTINGS).unwrap_or(0)) {
                    ui.label(RichText::new(format!("Below V{MIN_FOR_SETTINGS} the charger settings over Bluetooth may not work.")).color(C_TEMP));
                }
            }
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("Download updater (macOS)").on_hover_text(latest.mac_url.as_str()).clicked() {
                open_url(&latest.mac_url);
            }
            if ui.button("Windows version").on_hover_text(latest.win_url.as_str()).clicked() {
                open_url(&latest.win_url);
            }
            if ui.button("SkyRC page").on_hover_text(crate::firmware::PAGE).clicked() {
                open_url(crate::firmware::PAGE);
            }
        });
    }

    fn settings_card(&mut self, ui: &mut egui::Ui, ble: bool) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Charger settings").size(17.0).strong());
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
            ui.label(RichText::new("Reading the settings from the charger…").color(Color32::GRAY));
            ui.add_space(6.0);
        }
        let s = &mut self.settings_edit;
        let field_w = (ui.available_width() - 150.0 - 12.0).max(160.0);
        ui.add_enabled_ui(ble && self.settings.is_some(), |ui| {
            egui::Grid::new("settings").num_columns(2).spacing([12.0, 8.0]).min_col_width(150.0).show(ui, |ui| {
                let label = |ui: &mut egui::Ui, t: &str, help: &str| {
                    ui.label(RichText::new(t).color(Color32::LIGHT_GRAY)).on_hover_text(help);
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
                let b = egui::Button::new(RichText::new(format!("{}", k + 1)).strong())
                    .fill(if sel { ACCENT.linear_multiply(0.35) } else { Color32::TRANSPARENT })
                    .min_size(Vec2::new(30.0, 24.0));
                if ui.add(b).on_hover_text(format!("Slot {}", k + 1)).clicked() {
                    self.detail = Some(k);
                }
            }
            ui.add_space(12.0);
            ui.label(RichText::new(format!("Slot {}", i + 1)).size(22.0).strong().color(ACCENT));
            let state = if has_status { st.state_text() } else { "—".into() };
            let col = if st.is_error() { C_TEMP } else if st.state == 4 { C_CAP } else { Color32::LIGHT_GRAY };
            let r = ui.label(RichText::new(state).size(17.0).color(col).strong());
            if let Some(h) = st.error_help() {
                r.on_hover_text(h);
            }
            if has_cell {
                ui.label(RichText::new(if busy { " busy " } else { " cell " }).strong().color(Color32::BLACK).background_color(ACCENT));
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
                        ui.label(RichText::new("Process").size(17.0).strong());
                        ui.label(RichText::new("each charge, discharge and rest in this run").color(Color32::GRAY));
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
                        ui.label(RichText::new("Voltage and current").strong());
                        ui.checkbox(&mut slot.show[0], RichText::new("Voltage").color(C_VOLT));
                        ui.checkbox(&mut slot.show[1], RichText::new("Current").color(C_CUR));
                        ui.label(RichText::new("   background: green = charge, blue = discharge, grey = rest").small().color(Color32::GRAY));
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
        let row = |ui: &mut egui::Ui, k: &str, v: String, c: Color32, help: &str| {
            ui.label(RichText::new(k).color(Color32::LIGHT_GRAY)).on_hover_text(help);
            ui.label(RichText::new(v).monospace().size(15.0).color(c));
            ui.end_row();
        };
        let dash = |s: String| if has_status { s } else { "—".to_string() };
        card(ui, |ui| {
            ui.label(RichText::new("Live").size(17.0).strong());
            ui.add_space(2.0);
            ui.label(RichText::new(dash(format!("{:.3} V", st.mv as f32 / 1000.0))).monospace().size(34.0).color(C_VOLT));
            egui::Grid::new("live").num_columns(2).spacing([16.0, 5.0]).min_col_width(150.0).show(ui, |ui| {
                row(ui, "Current", dash(format!("{:.3} A", st.ma as f32 / 1000.0)), C_CUR, "The current the slot is charging or discharging with");
                row(ui, "Power", dash(format!("{:.2} W", st.mv as f32 * st.ma as f32 / 1e6)), Color32::WHITE, "Voltage × current");
                row(ui, "Capacity", dash(format!("{:.1} mAh", st.mah_tenths as f32 / 10.0)), C_CAP, "Charged or discharged in the present step, as the charger counts it");
                row(ui, "Energy", format!("{:.3} Wh", slot.energy_wh), Color32::WHITE, "Energy moved since the start (measured by this app)");
                row(ui, "Battery temperature", dash(format!("{:.1} °C", st.temp_tenths as f32 / 10.0)), C_TEMP, "From the slot's temperature sensor");
                let ir = if st.ir_mohm > 0 { format!("{} mΩ", st.ir_mohm) } else { "—".into() };
                row(ui, "Internal resistance", ir, Color32::WHITE, "Measured by the charger at the start of a charge (Bluetooth only)");
                let t = st.seconds;
                row(ui, "Routine time", dash(format!("{:02}:{:02}:{:02}", t / 3600, t % 3600 / 60, t % 60)), Color32::WHITE, "Time since the start of the present step");
                let cyc = match &slot.program {
                    Some(p) if p.mode == MODE_CYCLE => format!("{} of {}", st.count.max(1), p.cycle_count),
                    _ => if st.count > 0 { st.count.to_string() } else { "—".into() },
                };
                row(ui, "Cycle", cyc, Color32::WHITE, "Which cycle is running (Cycle mode)");
                row(ui, "Battery type (charger)", dash(TYPE_NAMES[st.batt_type.min(protocol::MAX_TYPE) as usize].to_string()), Color32::WHITE, "The type set for this slot on the charger");
            });
        });
        ui.add_space(6.0);

        let h = &slot.history;
        card(ui, |ui| {
            ui.label(RichText::new("This run").size(17.0).strong());
            ui.add_space(2.0);
            if h.is_empty() {
                ui.label(RichText::new("No readings yet. They are collected while the slot is busy.").color(Color32::GRAY));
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
            egui::Grid::new("run").num_columns(2).spacing([16.0, 5.0]).min_col_width(150.0).show(ui, |ui| {
                row(ui, "Running for", format!("{:02}:{:02}:{:02}", dur / 3600, dur % 3600 / 60, dur % 60), Color32::WHITE, "Since the first reading of this run");
                row(ui, "Charged in", format!("{chg:.0} mAh"), C_CAP, "Sum of all charge steps");
                row(ui, "Discharged out", format!("{dchg:.0} mAh"), C_CAP, "Sum of all discharge steps: the measured capacity");
                row(ui, "Lowest voltage", format!("{:.3} V", vmin / 1000.0), C_VOLT, "");
                row(ui, "Highest voltage", format!("{:.3} V", vmax / 1000.0), C_VOLT, "");
                row(ui, "Average voltage", format!("{:.3} V", slot.v_sum / h.len() as f64), C_VOLT, "");
                row(ui, "Highest current", format!("{:.3} A", imax / 1000.0), C_CUR, "");
                row(ui, "Highest temperature", format!("{tmax:.1} °C"), C_TEMP, "");
                row(ui, "Readings", h.len().to_string(), Color32::GRAY, "One reading per second");
            });
        });
        ui.add_space(6.0);

        card(ui, |ui| {
            ui.label(RichText::new("Program in this slot").size(17.0).strong());
            ui.add_space(2.0);
            match &slot.program {
                Some(p) => {
                    egui::Grid::new("prog").num_columns(2).spacing([16.0, 4.0]).min_col_width(150.0).show(ui, |ui| {
                        for (k, v) in program_rows(p) {
                            ui.label(RichText::new(k).color(Color32::LIGHT_GRAY));
                            ui.label(RichText::new(v).monospace());
                            ui.end_row();
                        }
                    });
                    if slot.unsent {
                        ui.label(RichText::new("Not sent to the charger yet").color(ACCENT));
                    }
                }
                None => {
                    ui.label(RichText::new("Not known: read it over USB, or send a program from the Programs tab.").color(Color32::GRAY));
                }
            }
        });
        if !(st.state > 0 && st.state < 4) {
            if let Some((guess, _)) = protocol::guess_cell(st.mv) {
                ui.add_space(6.0);
                card(ui, |ui| {
                    ui.label(RichText::new("Cell").size(17.0).strong());
                    ui.label(format!("Looks like: {guess}"));
                    ui.label(RichText::new("A guess from the resting voltage; the MC3000 cannot measure the chemistry.").small().color(Color32::GRAY));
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
        // Four slots side by side, like the charger itself.
        let w = ((avail.x - gap.x * 3.0) / 4.0).floor();
        let h = (avail.y - 40.0 - gap.y).floor();
        ui.horizontal(|ui| {
            for i in 0..4 {
                ui.allocate_ui_with_layout(
                    Vec2::new(w, h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| self.slot_panel(ui, i, Vec2::new(w, h)),
                );
            }
        });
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
        });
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
        let (fill, stroke) = if self.alarms.has(i) {
            (Color32::from_rgb(48, 28, 28), Stroke::new(3.0_f32, Color32::from_rgb(220, 60, 60)))
        } else if has_cell {
            (Color32::from_rgb(40, 34, 26), Stroke::new(2.5_f32, ACCENT))
        } else {
            (Color32::from_rgb(24, 26, 30), ui.style().visuals.widgets.noninteractive.bg_stroke)
        };
        let mut action: Option<bool> = None; // Some(true) = start, Some(false) = stop
        let mut open_detail = false;
        egui::Frame::group(ui.style())
            .fill(fill)
            .stroke(stroke)
            .inner_margin(8.0)
            .show(ui, |ui| {
                // Keep every slot the same outer size, whatever the border width.
                let inner = size - Vec2::splat(18.0 + 2.0 * (stroke.width - 1.0).max(0.0));
                ui.set_min_size(inner);
                ui.set_max_size(inner);
                let st = slot.status.clone().unwrap_or_default();
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Slot {}", i + 1)).size(17.0).strong().color(ACCENT));
                    let state = if slot.status.is_some() { st.state_text() } else { "—".into() };
                    let col = if st.is_error() {
                        C_TEMP
                    } else if st.state == 4 {
                        C_CAP
                    } else {
                        Color32::LIGHT_GRAY
                    };
                    let r = ui.label(RichText::new(state).color(col).strong());
                    if let Some(help) = st.error_help() {
                        r.on_hover_text(help);
                    }
                    if st.count > 0 && slot.program.as_ref().map_or(false, |p| p.mode == MODE_CYCLE) {
                        ui.label(format!("cycle {}", st.count));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Details ›").on_hover_text("All details of this slot").clicked() {
                            open_detail = true;
                        }
                        if has_cell {
                            ui.label(RichText::new(" cell ").strong().color(Color32::BLACK).background_color(ACCENT));
                        }
                    });
                });
                ui.horizontal(|ui| {
                    if unsent {
                        ui.label(RichText::new(" not sent ").small().strong().color(Color32::BLACK).background_color(ACCENT))
                            .on_hover_text("This program is not in the charger yet");
                    }
                    ui.add(egui::Label::new(RichText::new(prog_title).strong().size(14.0)).truncate());
                });
                ui.add(egui::Label::new(RichText::new(prog_line).color(Color32::GRAY).size(12.0)).truncate());
                ui.add_space(4.0);
                let v = |ui: &mut egui::Ui, on: &mut bool, c: Color32, txt: String, size: f32| {
                    let t = RichText::new(txt).monospace().size(size).color(if *on { c } else { Color32::DARK_GRAY });
                    if ui.add(egui::Label::new(t).sense(egui::Sense::click())).on_hover_text("Click to show or hide this line").clicked() {
                        *on = !*on;
                    }
                };
                v(ui, &mut slot.show[0], C_VOLT, format!("{:.3} V", st.mv as f32 / 1000.0), 26.0);
                let n = slot.history.len().max(1) as f64;
                let small = |t: String| RichText::new(t).monospace().size(13.0).color(Color32::LIGHT_GRAY);
                egui::Grid::new(("vals", i)).num_columns(2).spacing([14.0, 2.0]).min_col_width((inner.x - 14.0) / 2.0).show(ui, |ui| {
                    v(ui, &mut slot.show[1], C_CUR, format!("{:.2} A", st.ma as f32 / 1000.0), 14.0);
                    v(ui, &mut slot.show[2], C_CAP, format!("{:.1} mAh", st.mah_tenths as f32 / 10.0), 14.0);
                    ui.end_row();
                    v(ui, &mut slot.show[3], C_TEMP, format!("{:.1} °C", st.temp_tenths as f32 / 10.0), 14.0);
                    ui.label(
                        RichText::new(format!("{:02}:{:02}:{:02}", st.seconds / 3600, st.seconds % 3600 / 60, st.seconds % 60))
                            .monospace()
                            .size(14.0),
                    )
                    .on_hover_text("Routine time: since the start of the present charge, discharge or rest");
                    ui.end_row();
                    ui.label(small(format!("{:.2} W", st.mv as f32 * st.ma as f32 / 1e6))).on_hover_text("Power: voltage × current");
                    ui.label(small(format!("{:.2} Wh", slot.energy_wh))).on_hover_text("Energy moved since the start (measured by this app)");
                    ui.end_row();
                    let ir = if st.ir_mohm > 0 { format!("{} mΩ", st.ir_mohm) } else { "— mΩ".into() };
                    ui.label(small(ir)).on_hover_text("Internal resistance of the battery, measured by the charger at the start (Bluetooth)");
                    let avg = if slot.history.is_empty() { "avg —".to_string() } else { format!("avg {:.3} V", slot.v_sum / n) };
                    ui.label(small(avg)).on_hover_text("Average voltage since the start");
                    ui.end_row();
                });
                ui.add_space(4.0);
                // The slot button of the charger: start or stop this slot only.
                ui.horizontal(|ui| {
                    let w = ((ui.available_width() - ui.spacing().item_spacing.x) / 2.0).floor();
                    let tip = if ble { "" } else if usb { "Over USB the charger starts and stops all slots together; per slot needs Bluetooth" } else { "Not connected" };
                    let start = ui.add_enabled(ble && has_cell && !busy, egui::Button::new("▶ Start slot").min_size(Vec2::new(w, 24.0)));
                    let start = if tip.is_empty() { start } else { start.on_disabled_hover_text(tip) };
                    if start.clicked() {
                        action = Some(true);
                    }
                    let stop = ui.add_enabled(ble && busy, egui::Button::new("■ Stop slot").min_size(Vec2::new(w, 24.0)));
                    let stop = if tip.is_empty() { stop } else { stop.on_disabled_hover_text(tip) };
                    if stop.clicked() {
                        action = Some(false);
                    }
                });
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
        let Some(path) = rfd::FileDialog::new()
            .set_file_name("mc3000-readings.csv")
            .add_filter("CSV", &["csv"])
            .save_file()
        else {
            return;
        };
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
    fn library_panel(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("library")
            .resizable(false)
            .exact_width(300.0)
            .show(ctx, |ui| {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Programs").size(17.0).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(egui::Button::new(RichText::new("+ New").strong()).min_size(Vec2::new(70.0, 26.0))).clicked() {
                            let name = self.lib.unique_name("New program");
                            self.lib.programs.push(Saved { name, note: String::new(), program: Program::default(), origin: None, photos: Vec::new() });
                            self.selected = Some(self.lib.programs.len() - 1);
                            self.save_lib(ctx);
                        }
                    });
                });
                ui.label(RichText::new("Right-click a program for more options").small().color(Color32::GRAY));
                ui.add_space(4.0);
                // Filter: free text, plus a button for every battery type in the library.
                ui.horizontal(|ui| {
                    let clear_w = if self.lib_filter.is_empty() { 0.0 } else { 30.0 };
                    ui.add(
                        egui::TextEdit::singleline(&mut self.lib_filter)
                            .hint_text("Filter – e.g. AA, 18650, storage")
                            .desired_width(ui.available_width() - clear_w),
                    );
                    if !self.lib_filter.is_empty() && ui.small_button("✕").on_hover_text("Show all programs").clicked() {
                        self.lib_filter.clear();
                    }
                });
                // One row of battery types and one of modes, each as far as the library has them.
                // A button adds its word to the filter (or takes it out again).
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
                for row in [types, modes] {
                    if row.len() > 1 {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                            for t in row {
                                let on = self.lib_filter.split_whitespace().any(|w| w.eq_ignore_ascii_case(t));
                                let text = RichText::new(t).small().color(if on { Color32::BLACK } else { Color32::LIGHT_GRAY });
                                let chip = egui::Button::new(text)
                                    .fill(if on { ACCENT } else { Color32::from_rgb(44, 47, 54) })
                                    .corner_radius(9.0);
                                if ui.add(chip).clicked() {
                                    let mut words: Vec<&str> =
                                        self.lib_filter.split_whitespace().filter(|w| !w.eq_ignore_ascii_case(t)).collect();
                                    if !on {
                                        words.push(t);
                                    }
                                    self.lib_filter = words.join(" ");
                                }
                            }
                        });
                    }
                }
                ui.add_space(4.0);
                let words: Vec<String> = self.lib_filter.split_whitespace().map(|w| w.to_lowercase()).collect();

                let mut action: Option<LibAction> = None;
                let list_h = (ui.available_height() - 260.0).max(120.0);
                egui::Frame::default()
                    .fill(Color32::from_rgb(16, 17, 20))
                    .stroke(ui.style().visuals.widgets.noninteractive.bg_stroke)
                    .corner_radius(6.0)
                    .inner_margin(4.0)
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(ui.available_width(), list_h));
                        egui::ScrollArea::vertical().id_salt("liblist").max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
                            let n = self.lib.programs.len();
                            let mut shown = 0;
                            for i in 0..n {
                                if !words.is_empty() {
                                    let s = &self.lib.programs[i];
                                    let hay = format!("{} {} {}", s.name, s.program.summary(), s.note).to_lowercase();
                                    if !words.iter().all(|w| hay.contains(w)) {
                                        continue;
                                    }
                                }
                                shown += 1;
                                let r = library_row(ui, &self.lib.programs[i], self.selected == Some(i));
                                if r.clicked() || r.secondary_clicked() {
                                    self.selected = Some(i);
                                }
                                // Drag a program onto a slot card (see `slots_panel`).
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
                                    if ui.button("Copy").clicked() {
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
                                ui.vertical_centered(|ui| ui.label(RichText::new("No program matches the filter").color(Color32::GRAY)));
                            }
                            if n == 0 {
                                ui.add_space(8.0);
                                ui.vertical_centered(|ui| ui.label(RichText::new("No programs yet – click + New").color(Color32::GRAY)));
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
                    });
                match action {
                    Some(LibAction::Duplicate(i)) => {
                        let mut c = self.lib.programs[i].clone();
                        c.name = self.lib.unique_name(&format!("{} copy", c.name));
                        self.lib.programs.insert(i + 1, c);
                        self.selected = Some(i + 1);
                        self.save_lib(ctx);
                    }
                    Some(LibAction::Swap(a, b)) => {
                        self.lib.programs.swap(a, b);
                        self.selected = Some(b);
                        self.save_lib(ctx);
                    }
                    Some(LibAction::Delete(i)) => self.confirm = Some(Confirm::Delete(i)),
                    Some(LibAction::MarkChecked(i)) => {
                        if let Some(o) = self.lib.programs.get_mut(i).and_then(|s| s.origin.as_mut()) {
                            o.checked = true;
                        }
                        self.save_lib(ctx);
                    }
                    Some(LibAction::Share(i)) => self.share_open(ctx, i),
                    Some(LibAction::Import) => self.import_lib(ctx),
                    Some(LibAction::Export) => self.export_lib(ctx),
                    None => {}
                }
                ui.add_space(10.0);
                // The result can be taller than the space under the list: let it scroll.
                egui::ScrollArea::vertical().id_salt("photo").auto_shrink([false, false]).show(ui, |ui| {
                    card(ui, |ui| self.photo_panel(ui));
                });
            });
    }

    fn import_lib(&mut self, ctx: &egui::Context) {
        let Some(path) = rfd::FileDialog::new().add_filter("Programs", &["json"]).pick_file() else {
            return;
        };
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

    fn export_lib(&mut self, ctx: &egui::Context) {
        let Some(path) = rfd::FileDialog::new()
            .set_file_name("mc3000-programs.json")
            .add_filter("Programs", &["json"])
            .save_file()
        else {
            return;
        };
        let r = serde_json::to_string_pretty(&self.lib.for_export()).map_err(|e| e.to_string()).and_then(|s| std::fs::write(path, s).map_err(|e| e.to_string()));
        match r {
            Ok(_) => self.say(ctx, "Programs exported"),
            Err(e) => self.say(ctx, format!("Export failed: {e}")),
        }
    }

    fn photo_panel(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("📷 Recognise a cell with Claude").strong());
        if !self.key_saved {
            ui.label(RichText::new("Enter your Anthropic API key once:").small());
            ui.add(egui::TextEdit::singleline(&mut self.api_key).password(true).hint_text("sk-ant-…").desired_width(f32::INFINITY));
            if ui.button("Save key in Keychain").clicked() {
                match claude::save_key(&self.api_key) {
                    Ok(_) => self.key_saved = !self.api_key.trim().is_empty(),
                    Err(e) => self.photo_error = Some(format!("Saving failed: {e}")),
                }
            }
            return;
        }
        let hovering = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
        let drop = egui::Frame::group(ui.style())
            .fill(if hovering { ACCENT.linear_multiply(0.25) } else { Color32::from_rgb(30, 32, 36) })
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    match &self.photo {
                        Some(p) => ui.label(p.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default()),
                        None => ui.label("Drop a photo of the cell here"),
                    };
                    if ui.button("Choose photo…").clicked() {
                        if let Some(p) = rfd::FileDialog::new()
                            .add_filter("Photo", &["jpg", "jpeg", "png", "heic", "heif"])
                            .pick_file()
                        {
                            self.photo = Some(p);
                            self.reading = None;
                        }
                    }
                });
            });
        let _ = drop;
        ui.horizontal(|ui| {
            let can = self.photo.is_some() && !self.photo_busy;
            if ui.add_enabled(can, egui::Button::new("Read label")).clicked() {
                self.read_photo(ui.ctx());
            }
            if self.photo_busy {
                ui.spinner();
                ui.label("Claude is looking…");
            }
        });
        if let Some(e) = &self.photo_error {
            ui.colored_label(C_TEMP, e);
        }
        if let Some(r) = self.reading.clone() {
            ui.label(RichText::new(format!(
                "{} · {} · {} mAh{}",
                if r.brand_model.is_empty() { "unknown" } else { &r.brand_model },
                r.chemistry,
                r.capacity_mah.map(|c| c.to_string()).unwrap_or("?".into()),
                r.nominal_voltage.map(|v| format!(" · {v:.2} V")).unwrap_or_default()
            )).strong());
            if !r.notes.is_empty() {
                ui.label(RichText::new(format!("{} (confidence: {})", r.notes, r.confidence)).small());
            }
            if ui.button("Create program for this cell").clicked() {
                let prog = r.to_program(&Program::default());
                let base = if r.brand_model.is_empty() { "Cell from photo".to_string() } else { r.brand_model.clone() };
                let name = self.lib.unique_name(&base);
                self.lib.programs.push(Saved { name, note: r.notes.clone(), program: prog, origin: None, photos: Vec::new() });
                let i = self.lib.programs.len() - 1;
                self.selected = Some(i);
                let ctx = ui.ctx().clone();
                self.save_lib(&ctx);
                // The photo Claude read becomes the program's first photo (as a copy).
                if let Some(p) = self.photo.clone() {
                    self.lib_photo_add(&ctx, i, vec![p], true);
                }
                self.say(&ctx, "Program created – check the values");
            }
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("Model").small());
            let w = (ui.available_width() - 112.0).max(60.0);
            ui.add(egui::TextEdit::singleline(&mut self.model).desired_width(w).font(egui::TextStyle::Small));
            if ui.small_button("Forget key").clicked() {
                let _ = claude::save_key("");
                self.api_key.clear();
                self.key_saved = false;
            }
        });
    }

    fn read_photo(&mut self, ctx: &egui::Context) {
        let Some(path) = self.photo.clone() else { return };
        let key = self.api_key.clone();
        let model = self.model.trim().to_string();
        let (tx, rx) = channel();
        self.photo_rx = Some(rx);
        self.photo_busy = true;
        self.photo_error = None;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let r = claude::read_cell(&path, &key, &model);
            let _ = tx.send(PhotoMsg::Done(r));
            ctx.request_repaint();
        });
    }

    fn programs(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        egui::ScrollArea::vertical().id_salt("progscroll").auto_shrink([false, false]).show(ui, |ui| {
            ui.columns(2, |cols| {
                // Editor
                let ui = &mut cols[0];
                card(ui, |ui| {
                    ui.label(RichText::new("Edit program").size(17.0).strong());
                    ui.add_space(6.0);
                    if let Some(i) = self.selected {
                        let saved = &mut self.lib.programs[i];
                        if program_editor(ui, saved, &self.app_settings.safety) {
                            self.save_lib(&ctx);
                        }
                        ui.add_space(8.0);
                        self.lib_photos_ui(ui, i);
                        ui.add_space(8.0);
                        let share = ui
                            .add_enabled(!self.lib.programs[i].unchecked(), egui::Button::new("Share to community database…"))
                            .on_hover_text("Share this program and its cell with the community database")
                            .on_disabled_hover_text("Mark it as checked first");
                        if share.clicked() {
                            self.share_open(&ctx, i);
                        }
                    } else {
                        ui.label(RichText::new("Pick a program on the left or click + New.").color(Color32::GRAY));
                    }
                });

                // Slots
                let ui = &mut cols[1];
                card(ui, |ui| self.slots_panel(ui, &ctx));
            });
        });
    }

    /// Whether a cell is in the slot and what kind it looks like (from its resting voltage).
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

    fn slot_cell_line(&self, ui: &mut egui::Ui, i: usize) {
        let mut guess_line: Option<(String, &'static str)> = None;
        ui.horizontal(|ui| {
            ui.add_space(26.0);
            guess_line = self.slot_cell_info(ui, i);
        });
        if let Some((text, help)) = guess_line {
            ui.horizontal(|ui| {
                ui.add_space(26.0);
                ui.add(egui::Label::new(RichText::new(text).size(12.5).color(Color32::LIGHT_GRAY)).wrap()).on_hover_text(help);
            });
        }
    }

    /// The readings line; returns the "looks like" line to show below it.
    fn slot_cell_info(&self, ui: &mut egui::Ui, i: usize) -> Option<(String, &'static str)> {
        let grey = |t: &str| RichText::new(t).color(Color32::GRAY).size(12.5);
        if !self.can_send() {
            ui.label(grey("Not connected – connect the charger to see if a cell is in this slot"));
            return None;
        }
        let Some(st) = &self.slots[i].status else {
            ui.label(grey("Waiting for the charger…"));
            return None;
        };
        if st.is_error() {
            let r = ui.label(RichText::new(format!("⚠ {}", st.state_text())).color(C_TEMP).strong());
            if let Some(h) = st.error_help() {
                r.on_hover_text(h);
            }
            return None;
        }
        let busy = st.state > 0 && st.state < 4;
        let Some((guess, types)) = protocol::guess_cell(st.mv) else {
            if busy {
                ui.label(RichText::new(st.state_text()).color(ACCENT));
            } else {
                ui.label(grey("Empty"));
            }
            return None;
        };
        ui.label(RichText::new(if busy { " busy " } else { " cell " }).small().strong().color(Color32::BLACK).background_color(ACCENT));
        let mut info = format!("{:.3} V  {:.1} °C", st.mv as f32 / 1000.0, st.temp_tenths as f32 / 10.0);
        if st.ir_mohm > 0 {
            info += &format!("  {} mΩ", st.ir_mohm);
        }
        ui.label(RichText::new(info).monospace().size(12.5).color(C_VOLT));
        let set = TYPE_NAMES[st.batt_type.min(protocol::MAX_TYPE) as usize];
        if busy {
            // Under charge or discharge the voltage says little about the type.
            ui.label(RichText::new(format!("{} – {set}", st.state_text())).size(12.5).color(Color32::LIGHT_GRAY));
            return None;
        }
        let help = "The MC3000 cannot measure what kind of cell it is. This is a guess from the resting voltage; \
                    check the label on the cell (or use Recognise a cell with Claude).";
        let prog_type = self.slots[i].program.as_ref().map(|p| p.batt_type).unwrap_or(st.batt_type);
        if !types.is_empty() && !types.contains(&prog_type) {
            let prog = TYPE_NAMES[prog_type.min(protocol::MAX_TYPE) as usize];
            ui.label(RichText::new(format!("⚠ set to {prog}")).size(12.5).color(C_TEMP).strong())
                .on_hover_text("The voltage does not fit the battery type of this slot's program. Check the cell before you start.");
        }
        Some((format!("Looks like: {guess}"), help))
    }

    fn slots_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Charger slots").size(17.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.connected && ui.button("⟲ Read all").on_hover_text("Read the programs of all slots back from the charger").clicked() {
                    for s in 0..4 {
                        self.send(Cmd::ReadProgram(s));
                    }
                }
            });
        });
        ui.add_space(6.0);
        for i in 0..4 {
            let look = self.slot_look(i);
            let red = Color32::from_rgb(230, 70, 70);
            let green = Color32::from_rgb(70, 200, 110);
            let (fill, stroke, icon) = match look {
                SlotLook::Empty => (Color32::from_rgb(30, 32, 37), ui.style().visuals.widgets.noninteractive.bg_stroke, None),
                SlotLook::Cell => (Color32::from_rgb(40, 34, 26), Stroke::new(1.5_f32, ACCENT), Some(ACCENT)),
                SlotLook::Ready => (Color32::from_rgb(24, 40, 30), Stroke::new(1.5_f32, green), Some(green)),
                SlotLook::Wrong => {
                    // Blink: a cell with a program that does not fit it.
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                    let on = (ui.input(|i| i.time) * 2.5) as i64 % 2 == 0;
                    let c = if on { red } else { Color32::from_rgb(90, 40, 40) };
                    (if on { Color32::from_rgb(60, 26, 26) } else { Color32::from_rgb(40, 28, 28) }, Stroke::new(2.5_f32, c), Some(c))
                }
            };
            let (prog_title, prog_line) = self.slot_program_text(i, true);
            // Drag handle under the content (so the buttons keep working), at the place the
            // tile had in the last frame: drag the tile onto another slot to copy its program.
            let rect_key = ui.id().with(("slot-rect", i));
            if self.slots[i].program.is_some() {
                if let Some(r) = ui.data(|d| d.get_temp::<egui::Rect>(rect_key)) {
                    let drag = ui
                        .interact(r, ui.id().with(("slot-drag", i)), egui::Sense::drag())
                        .on_hover_cursor(egui::CursorIcon::Grab);
                    drag.dnd_set_drag_payload(DragSlot(i));
                }
            }
            let card = egui::Frame::default()
                .fill(fill)
                .stroke(stroke)
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    // Text that can be selected would catch the drag of the tile.
                    ui.style_mut().interaction.selectable_labels = false;
                    ui.horizontal(|ui| {
                        if let Some(c) = icon {
                            battery_icon(ui, c).on_hover_text(match look {
                                SlotLook::Ready => "A cell is in this slot and it has a program",
                                SlotLook::Wrong => "The cell does not fit the battery type set for this slot",
                                _ => "A cell is in this slot, but no program is chosen here",
                            });
                        }
                        ui.add_sized(Vec2::new(48.0, 20.0), egui::Label::new(RichText::new(format!("Slot {}", i + 1)).strong().color(ACCENT)));
                        if self.slots[i].unsent {
                            ui.label(RichText::new(" not sent ").small().strong().color(Color32::BLACK).background_color(ACCENT));
                        }
                        ui.add(egui::Label::new(RichText::new(prog_title).strong().size(14.0)).truncate());
                    });
                    if self.slot_unchecked(i).is_some() {
                        ui.horizontal(|ui| {
                            ui.add_space(26.0);
                            ui.label(RichText::new("⚠ from community database – unchecked").size(12.5).color(WARN))
                                .on_hover_text("Compare this program with the label on the cell, then mark it as checked in the Programs tab.");
                        });
                    }
                    ui.horizontal(|ui| {
                        ui.add_space(26.0);
                        ui.add(egui::Label::new(RichText::new(prog_line).monospace().size(12.5).color(Color32::LIGHT_GRAY)).truncate());
                    });
                    self.slot_cell_line(ui, i);
                    // The voltage mismatch is already shown in the cell line.
                    let warnings: Vec<Warning> =
                        self.slot_warnings(i).into_iter().filter(|w| w.kind != WarningKind::CellVoltageMismatch).collect();
                    if !warnings.is_empty() {
                        ui.horizontal(|ui| {
                            ui.add_space(26.0);
                            ui.vertical(|ui| warning_lines(ui, &warnings));
                        });
                    }
                    ui.horizontal(|ui| {
                        ui.add_space(26.0);
                        // The charger only sends its programs back over USB.
                        if self.connected && ui.button("Read").on_hover_text("Read this slot's program back from the charger").clicked() {
                            self.send(Cmd::ReadProgram(i as u8));
                        }
                        let has = self.slots[i].program.is_some();
                        if ui.add_enabled(self.can_send() && has, egui::Button::new("Send")).clicked() {
                            self.request_send(vec![i]);
                        }
                        let in_lib = self.slots[i].program.as_ref().map_or(true, |p| self.lib.programs.iter().any(|s| &s.program == p));
                        if !in_lib && ui.button("Save to library").clicked() {
                            let p = self.slots[i].program.clone().unwrap();
                            let name = self.lib.unique_name(&format!("Slot {} – {}", i + 1, p.summary()));
                            self.lib.programs.push(Saved { name, note: String::new(), program: p, origin: None, photos: Vec::new() });
                            self.selected = Some(self.lib.programs.len() - 1);
                            self.save_lib(ctx);
                        }
                        if ui
                            .add_enabled(has, egui::Button::new("Clear"))
                            .on_hover_text("Take the program out of this slot here in the app. The charger keeps whatever was last sent to it.")
                            .clicked()
                        {
                            self.slots[i].program = None;
                            self.slots[i].unsent = false;
                        }
                    });
                });
            ui.data_mut(|d| d.insert_temp(rect_key, card.response.rect));
            // Drop target for a program dragged from the library or from another slot.
            let from_slot = card.response.dnd_hover_payload::<DragSlot>().map_or(false, |d| d.0 != i);
            if card.response.dnd_hover_payload::<DragProgram>().is_some() || from_slot {
                ui.painter().rect_stroke(card.response.rect, 6.0, Stroke::new(2.5_f32, ACCENT), egui::StrokeKind::Inside);
            }
            // Releasing takes the payload whatever its kind, so first look which kind it is.
            let dropped: Option<Program> = if card.response.dnd_hover_payload::<DragProgram>().is_some() {
                card.response.dnd_release_payload::<DragProgram>().and_then(|d| self.lib.programs.get(d.0).map(|s| s.program.clone()))
            } else if let Some(d) = card.response.dnd_release_payload::<DragSlot>() {
                if d.0 != i { self.slots[d.0].program.clone() } else { None }
            } else {
                None
            };
            if let Some(program) = dropped {
                if self.put_in_slot(ctx, i, program) {
                    self.say(ctx, "Copied – press ‘Send’ or ‘Start’");
                }
            }
            ui.add_space(4.0);
        }
        ui.add_space(4.0);
        let start_text = if self.running { "■  Stop all slots".to_string() } else { self.start_label() };
        let start = egui::Button::new(RichText::new(start_text).strong().color(Color32::WHITE))
            .fill(if self.running { Color32::from_rgb(190, 60, 60) } else { Color32::from_rgb(40, 150, 80) })
            .min_size(Vec2::new(ui.available_width(), 36.0));
        if ui.add(start).clicked() {
            if self.running {
                self.stop(ctx);
            } else {
                self.request_start(ctx, None, true);
            }
        }
        ui.add_space(2.0);
        ui.label(
            RichText::new("Start first sends unsent slots to the charger, then starts every slot that holds a cell.")
                .small()
                .color(Color32::GRAY),
        );
    }
}

#[derive(Clone, Copy)]
enum LibAction {
    Duplicate(usize),
    Swap(usize, usize),
    Delete(usize),
    MarkChecked(usize),
    Share(usize),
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

/// One orange line per warning (long texts wrap).
fn warning_lines(ui: &mut egui::Ui, warnings: &[Warning]) {
    for w in warnings {
        let t = RichText::new(format!("⚠ {}", w.text)).size(12.5).color(WARN);
        ui.add(egui::Label::new(t).wrap());
    }
}

/// A panel with the same fill, border, corners and padding everywhere.
fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::default()
        .fill(Color32::from_rgb(24, 26, 30))
        .stroke(ui.style().visuals.widgets.noninteractive.bg_stroke)
        .corner_radius(8.0)
        .inner_margin(12.0)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui)
        })
        .inner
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

/// A small battery, drawn (the fonts have no such sign).
fn battery_icon(ui: &mut egui::Ui, c: Color32) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::new(24.0, 13.0), egui::Sense::hover());
    let body = egui::Rect::from_min_max(rect.min, rect.max - Vec2::new(3.0, 0.0));
    let p = ui.painter();
    p.rect_stroke(body, 2.0, Stroke::new(1.5_f32, c), egui::StrokeKind::Inside);
    p.rect_filled(body.shrink(3.0), 1.0, c);
    p.rect_filled(egui::Rect::from_min_max(Pos2::new(body.max.x, rect.center().y - 3.0), Pos2::new(rect.max.x, rect.center().y + 3.0)), 1.0, c);
    r
}

/// A slot's program being dragged to another slot.
#[derive(Clone, Copy)]
struct DragSlot(usize);

/// One program in the library list: name on top, summary below, full width.
fn library_row(ui: &mut egui::Ui, s: &Saved, selected: bool) -> egui::Response {
    let w = ui.available_width();
    let unchecked = s.unchecked();
    let (rect, r) = ui.allocate_exact_size(Vec2::new(w, if unchecked { 56.0 } else { 42.0 }), egui::Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    let bg = if selected {
        ACCENT.linear_multiply(0.30)
    } else if r.hovered() {
        Color32::from_rgb(36, 38, 44)
    } else {
        Color32::TRANSPARENT
    };
    painter.rect_filled(rect, 4.0, bg);
    if selected {
        painter.rect_filled(egui::Rect::from_min_size(rect.min, Vec2::new(3.0, rect.height())), 1.5, ACCENT);
    }
    let x = rect.left() + 10.0;
    let name = ui.fonts(|f| {
        f.layout_no_wrap(s.name.clone(), egui::FontId::proportional(14.0), Color32::WHITE)
    });
    painter.galley(Pos2::new(x, rect.top() + 4.0), name, Color32::WHITE);
    painter.text(
        Pos2::new(x, rect.top() + 24.0),
        egui::Align2::LEFT_TOP,
        s.program.summary(),
        egui::FontId::monospace(11.0),
        Color32::GRAY,
    );
    if unchecked {
        // On the orange of a selected row the warning orange is hard to read; white is (about 5:1).
        let warn = if selected { Color32::WHITE } else { WARN };
        painter.text(Pos2::new(x, rect.bottom() - 5.0), egui::Align2::LEFT_BOTTOM, "⚠ from community database – unchecked", egui::FontId::proportional(11.0), warn);
    }
    r
}

/// The program editor (name, settings, note) with the charger's own terms; only the
/// settings that matter for the chosen type and mode are shown. Returns true when something changed.
fn program_editor(ui: &mut egui::Ui, saved: &mut Saved, safety: &SafetySettings) -> bool {
    use protocol::{has_peak, is_li, MODE_BREAKIN, MODE_CHARGE, MODE_DISCHARGE, MODE_STORAGE};
    let before = saved.clone();
    let mut commit = false;
    const LABEL_W: f32 = 150.0;
    const VALUE_W: f32 = 92.0;
    let field_w = (ui.available_width() - LABEL_W - 12.0).max(200.0);
    // Every value box the same width, every slider the same length: the right edges line up.
    ui.spacing_mut().interact_size.x = VALUE_W;
    ui.spacing_mut().slider_width = field_w - VALUE_W - ui.spacing().item_spacing.x;
    let label = |ui: &mut egui::Ui, t: &str, help: &str| {
        ui.label(RichText::new(t).color(Color32::LIGHT_GRAY)).on_hover_text(help);
    };
    if let Some(o) = saved.origin.as_mut() {
        if o.checked {
            ui.label(RichText::new(format!("from community database (cell {}, shared by {}) – checked", o.cell, o.by)).small().color(Color32::GRAY));
        } else {
            ui.horizontal(|ui| {
                ui.label(RichText::new("⚠ from community database – unchecked").color(WARN).strong());
                if ui.button("Mark as checked").clicked() {
                    o.checked = true;
                    commit = true;
                }
            });
            ui.add(
                egui::Label::new(
                    RichText::new(format!("Cell {}, shared by {}. Compare every value with the label on the cell before you mark it as checked.", o.cell, o.by))
                        .small()
                        .color(Color32::GRAY),
                )
                .wrap(),
            );
        }
        ui.add_space(4.0);
    }
    let p = &mut saved.program;
    let ty = p.batt_type.min(protocol::MAX_TYPE);
    let li = is_li(ty);
    let m = p.mode;
    let storage = li && m == MODE_STORAGE;
    let charges = m != MODE_DISCHARGE;
    let discharges = m != MODE_CHARGE;
    let both = m != MODE_CHARGE && m != MODE_DISCHARGE && !storage;
    egui::Grid::new("editor").num_columns(2).spacing([12.0, 8.0]).min_col_width(LABEL_W).show(ui, |ui| {
        label(ui, "Name", "Your name for this program");
        commit |= ui.add(egui::TextEdit::singleline(&mut saved.name).desired_width(field_w)).lost_focus();
        ui.end_row();

        label(ui, "Battery type", "BATT TYPE: the chemistry of the cell. A wrong type can damage the battery.");
        let mut t = p.batt_type;
        egui::ComboBox::from_id_salt("btype")
            .width(field_w)
            .selected_text(p.type_name())
            .show_ui(ui, |ui| {
                for (k, n) in TYPE_NAMES.iter().enumerate() {
                    ui.selectable_value(&mut t, k as u8, *n).on_hover_text(protocol::TYPE_HELP[k]);
                }
            })
            .response
            .on_hover_text(protocol::TYPE_HELP[ty as usize]);
        if t != p.batt_type {
            p.set_type(t);
        }
        ui.end_row();

        label(ui, "Mode", "OPERATION MODE: what the slot does with the cell");
        let mut nm = p.mode;
        egui::ComboBox::from_id_salt("bmode")
            .width(field_w)
            .selected_text(p.mode_name())
            .show_ui(ui, |ui| {
                for (k, n) in protocol::mode_names(p.batt_type).iter().enumerate() {
                    if protocol::mode_allowed(p.batt_type, k as u8) {
                        ui.selectable_value(&mut nm, k as u8, *n).on_hover_text(protocol::mode_help(p.batt_type, k as u8));
                    }
                }
            })
            .response
            .on_hover_text(protocol::mode_help(p.batt_type, p.mode));
        if nm != p.mode {
            p.set_mode(nm);
        }
        ui.end_row();

        let l = p.limits();
        if !li && m == MODE_BREAKIN {
            label(ui, "Nominal capacity", "The rated capacity of the cell; Break_in charges and checks against it");
            let mut c = p.capacity.max(100);
            ui.add(egui::Slider::new(&mut c, 100..=50000).logarithmic(true).step_by(100.0).suffix(" mAh"));
            p.capacity = c;
        } else {
            label(ui, "Capacity", "Safety cut: the slot stops when this much has been charged or discharged (OFF = no limit)");
            off_slider(ui, &mut p.capacity, 2000, 100..=50000, 100.0, " mAh", true);
        }
        ui.end_row();

        if charges {
            label(ui, "C.Current", "Charge current (0.05-3.00 A). Over 2 A per slot only with 1-2 slots in use.");
            let mut c = p.charge_current;
            if ui.add(egui::Slider::new(&mut c, l.charge_current.0..=l.charge_current.1).step_by(10.0).suffix(" mA")).changed() {
                p.set_charge_current(c);
            }
            ui.end_row();
        }
        if discharges {
            label(ui, "D.Current", "Discharge current (0.05-2.00 A); the charger may lower it when it gets too warm");
            let mut d = p.discharge_current;
            if ui.add(egui::Slider::new(&mut d, l.discharge_current.0..=l.discharge_current.1).step_by(10.0).suffix(" mA")).changed() {
                p.set_discharge_current(d);
            }
            ui.end_row();
        }

        if charges {
            let (t, h) = if storage {
                ("Storage voltage", "The voltage the cell is brought to for storage")
            } else {
                ("Target voltage", "Charge end voltage: charging stops (Li: switches to constant voltage) at this voltage")
            };
            label(ui, t, h);
            ui.add(egui::Slider::new(&mut p.charge_end_v, l.charge_end_v.0..=l.charge_end_v.1).step_by(10.0).suffix(" mV"));
            ui.end_row();
        }
        if discharges && !storage {
            label(ui, "Cut voltage", "Discharge end voltage: discharging stops at this voltage");
            ui.add(egui::Slider::new(&mut p.discharge_end_v, l.discharge_end_v.0..=l.discharge_end_v.1).step_by(10.0).suffix(" mV"));
            ui.end_row();
        }

        if charges && !has_peak(ty) {
            label(ui, "Termination", "Charging ends when the current has dropped to this value (constant-voltage phase)");
            let def = (p.charge_current / 10).max(10);
            off_slider(ui, &mut p.charge_end_current, def, 10..=p.charge_current.max(10), 10.0, " mA", false);
            ui.end_row();
        }
        if discharges {
            label(ui, "D.Reduce", "At the cut voltage the current is lowered step by step down to this value, for a more complete discharge (OFF = stop at once)");
            let def = (p.discharge_current / 2).max(10);
            off_slider(ui, &mut p.discharge_end_current, def, 10..=p.discharge_current.max(10), 10.0, " mA", false);
            ui.end_row();
        }

        if charges && has_peak(ty) {
            label(ui, "Delta peak", "−ΔV: charging ends when the voltage has dropped this much after its peak (0 = 0dV, zero-delta-V)");
            ui.add(egui::Slider::new(&mut p.peak_sense_mv, 0..=20).suffix(" mV").custom_formatter(|v, _| {
                if v == 0.0 { "0dV".into() } else { format!("{v:.0}") }
            }));
            ui.end_row();
            label(ui, "Trickle", "Small current after a full charge to keep the cell topped up");
            off_slider(ui, &mut p.trickle_ma, 50, 10..=300, 10.0, " mA", false);
            ui.end_row();
        }

        if both {
            label(ui, "C.Resting", "Rest time after charging, before the next step");
            ui.add(egui::Slider::new(&mut p.rest_min, 0..=240).suffix(" min"));
            ui.end_row();
        }
        if discharges && !storage {
            label(ui, "D.Resting", "Rest time after discharging, before the next step");
            ui.add(egui::Slider::new(&mut p.d_rest_min, 0..=240).suffix(" min"));
            ui.end_row();
        }

        if m == MODE_CYCLE {
            label(ui, "Cycle count", "How many times the cycle is done");
            ui.add(egui::Slider::new(&mut p.cycle_count, 1..=99));
            ui.end_row();
            label(ui, "Cycle mode", "Order of the cycle: C = charge, D = discharge");
            let mut cm = p.cycle_mode;
            egui::ComboBox::from_id_salt("cmode")
                .width(field_w)
                .selected_text(CYCLE_MODES[p.cycle_mode.min(3) as usize])
                .show_ui(ui, |ui| {
                    for (k, n) in CYCLE_MODES.iter().enumerate() {
                        ui.selectable_value(&mut cm, k as u8, *n);
                    }
                })
                .response
                .on_hover_text("C = charge, D = discharge");
            p.cycle_mode = cm;
            ui.end_row();
        }

        if charges {
            label(ui, "Restart voltage", "After a full charge the slot charges again when the voltage drops below this (OFF = never)");
            let lo = l.restart_v.0;
            let hi = l.restart_v.1.max(lo);
            off_slider(ui, &mut p.restart_v, protocol::RST_VOL_DEF[ty as usize].clamp(lo, hi), lo..=hi, 10.0, " mV", false);
            ui.end_row();
        }

        label(ui, "Cut temperature", "The slot stops when the battery gets this warm (OFF = no limit)");
        let mut ct = p.cut_temp_c as u16;
        off_slider(ui, &mut ct, 45, 20..=70, 1.0, " °C", false);
        p.cut_temp_c = ct as u8;
        ui.end_row();

        label(ui, "Cut time", "Safety timer: the slot stops after this many minutes per step (OFF = no limit)");
        off_slider(ui, &mut p.cut_time_min, 600, 1..=1440, 1.0, " min", true);
        ui.end_row();

        label(ui, "Note", "Your own note");
        commit |= ui.add(egui::TextEdit::singleline(&mut saved.note).desired_width(field_w)).lost_focus();
        ui.end_row();
    });
    saved.program.clamp();
    ui.add_space(6.0);
    ui.label(RichText::new(saved.program.summary()).monospace().color(Color32::GRAY));
    warning_lines(ui, &safety::check_program(&saved.program, None, safety));
    // Name and note are saved when the field is left; settings at once.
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
        3 => Color32::GRAY,
        4 => C_CAP,
        _ => Color32::DARK_GRAY,
    }
}

fn detail_phases(ui: &mut egui::Ui, h: &[Sample]) {
    let ph = phases(h);
    if ph.is_empty() {
        ui.label(RichText::new("No steps yet. They appear as soon as the slot is busy.").color(Color32::GRAY));
        return;
    }
    let hms = |s: f32| {
        let s = s.max(0.0) as u32;
        format!("{:02}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
    };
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
                ui.label(RichText::new(hms(p.t0)).monospace());
                ui.label(RichText::new(hms(p.t1 - p.t0 + 1.0)).monospace());
                ui.label(RichText::new(format!("{:.3} → {:.3} V", p.v0 / 1000.0, p.v1 / 1000.0)).monospace().color(C_VOLT));
                let cap = if p.state == 1 || p.state == 2 { format!("{:.0} mAh", p.mah) } else { "—".into() };
                ui.label(RichText::new(cap).monospace().color(C_CAP));
                ui.label(RichText::new(format!("{:.1} °C", p.tmax)).monospace().color(C_TEMP));
                ui.end_row();
            }
        });
    });
}

fn draw_plot(ui: &mut egui::Ui, hist: &[Sample], show: [bool; 4], size: Vec2, bands: bool) -> egui::Response {
    let size = Vec2::new(size.x.max(50.0), size.y.max(40.0));
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, Color32::from_rgb(16, 17, 20));
    let plot = rect.shrink2(Vec2::new(42.0, 10.0)).translate(Vec2::new(4.0, -4.0));
    let grid = Stroke::new(1.0_f32, Color32::from_rgb(40, 42, 48));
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
            Color32::from_rgb(90, 92, 100),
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
                painter.text(
                    Pos2::new(rect.left() + 4.0, y),
                    egui::Align2::LEFT_CENTER,
                    label,
                    egui::FontId::monospace(10.0),
                    col.linear_multiply(0.8),
                );
            }
        }
    }
    let mins = t_max / 60.0;
    painter.text(
        Pos2::new(plot.right(), rect.bottom() - 2.0),
        egui::Align2::RIGHT_BOTTOM,
        format!("{mins:.0} min"),
        egui::FontId::monospace(10.0),
        Color32::GRAY,
    );
    resp
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_events(ctx);

        // Dropped photos: for the share window when it takes photos, else for Claude.
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() && self.share_wants_photos() {
            self.share_add_photos(ctx, dropped);
        } else if let Some(p) = dropped.into_iter().next() {
            self.photo = Some(p);
            self.reading = None;
            self.photo_error = None;
            self.tab = Tab::Programs;
        }

        self.db_poll(ctx);
        if self.tab == Tab::Database && !self.db.opened {
            self.db_refresh(ctx);
            self.share_check(ctx);
        }
        self.share_poll(ctx);
        self.lib_photos_poll(ctx);

        self.top_bar(ctx);
        self.alarm_bar(ctx);

        if let Some((msg, until)) = self.toast.clone() {
            if ctx.input(|i| i.time) < until {
                egui::TopBottomPanel::bottom("toast").show(ctx, |ui| {
                    ui.label(RichText::new(msg).color(ACCENT));
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            } else {
                self.toast = None;
            }
        }
        if self.show_log {
            egui::TopBottomPanel::bottom("log").resizable(true).default_height(140.0).show(ctx, |ui| {
                egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
                    for l in &self.log {
                        ui.label(RichText::new(l).monospace().small());
                    }
                });
            });
        }

        if self.tab == Tab::Programs {
            self.library_panel(ctx);
        }
        if self.tab == Tab::Database {
            self.db_banner(ctx);
            self.db_list_panel(ctx);
        }
        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            Tab::Monitor => self.monitor(ui),
            Tab::Programs => self.programs(ui),
            Tab::Database => self.db_detail(ui),
            Tab::Charger => self.charger(ui),
        });
        self.confirm_window(ctx);
        self.db_windows(ctx);
        self.share_window(ctx);
        self.lib_photo_window(ctx);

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
