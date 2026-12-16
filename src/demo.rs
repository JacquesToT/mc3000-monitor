//! Demo worker: a simulated charger with the same interface as `usb::spawn`.
//! It never touches USB, Bluetooth or the network.

use crate::protocol::{self, ChargerSettings, Program, Status};
use crate::usb::{Cmd, Ev, FlashEv, LinkKind};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(250);
/// Simulated seconds per real second.
const SPEEDUP: f32 = 20.0;

const IDLE: u8 = 0;
const CHARGING: u8 = 1;
const DISCHARGING: u8 = 2;
const DONE: u8 = 4;

struct SimSlot {
    program: Program,
    /// A cell sits in the slot (an empty slot stays idle, also when started).
    cell: bool,
    state: u8,
    /// Simulated seconds since the start.
    secs: f32,
    mah: f32,
    mv: f32,
}

pub struct Sim {
    slots: [SimSlot; 4],
    settings: ChargerSettings,
}

fn program(batt_type: u8, mode: u8, capacity: u16, charge_ma: u16, discharge_ma: u16) -> Program {
    let mut p = Program::default();
    p.set_type(batt_type);
    p.set_mode(mode);
    p.capacity = capacity;
    p.set_charge_current(charge_ma);
    p.set_discharge_current(discharge_ma);
    p
}

/// Voltage (mV) of the cell after `f` of the capacity (0..1) has moved; plain piecewise lines.
fn curve(p: &Program, charging: bool, f: f32) -> f32 {
    let f = f.clamp(0.0, 1.0);
    let li = protocol::is_li(p.batt_type);
    let (lo, hi) = match (charging, li) {
        (true, true) => (3600.0, p.charge_end_v as f32),
        (true, false) => (1300.0, 1480.0),
        (false, true) => (p.discharge_end_v as f32, p.charge_end_v as f32 - 50.0),
        (false, false) => (p.discharge_end_v as f32, 1350.0),
    };
    if charging {
        let s = if f < 0.9 { 0.8 * f / 0.9 } else { 0.8 + 0.2 * (f - 0.9) / 0.1 };
        lo + (hi - lo) * s
    } else {
        let d = if f < 0.9 { 0.35 * f / 0.9 } else { 0.35 + 0.65 * (f - 0.9) / 0.1 };
        hi - (hi - lo) * d
    }
}

impl Sim {
    pub fn new() -> Sim {
        let slot = |program: Program, cell: bool, state: u8, mah: f32, mv: f32| SimSlot { program, cell, state, secs: 0.0, mah, mv };
        let mut s = Sim {
            slots: [
                // Eneloop AA, charging at 1.0 A.
                slot(program(6, 0, 1900, 1000, 500), true, CHARGING, 0.0, 0.0),
                // Li-ion 18650, discharging at 0.5 A.
                slot(program(0, 3, 2600, 1000, 500), true, DISCHARGING, 0.0, 0.0),
                // NiMH AAA, finished.
                slot(program(3, 0, 800, 500, 250), true, DONE, 796.4, 1432.0),
                // Empty slot.
                slot(program(0, 0, 2000, 1000, 500), false, IDLE, 0.0, 0.0),
            ],
            settings: ChargerSettings::default(),
        };
        s.slots[2].secs = 5400.0;
        for i in [0, 1] {
            let sl = &mut s.slots[i];
            sl.mv = curve(&sl.program, sl.state == CHARGING, 0.0);
        }
        s
    }

    /// Advance simulated time by `dt` seconds.
    pub fn step(&mut self, dt: f32) {
        for sl in &mut self.slots {
            let charging = sl.state == CHARGING;
            if !charging && sl.state != DISCHARGING {
                continue;
            }
            let ma = if charging { sl.program.charge_current } else { sl.program.discharge_current } as f32;
            sl.secs += dt;
            sl.mah += ma * dt / 3600.0;
            let f = sl.mah / sl.program.capacity.max(1) as f32;
            sl.mv = curve(&sl.program, charging, f);
            // Charging ends at the capacity, discharging at the cut-off voltage.
            let end = if charging { f >= 1.0 } else { sl.mv <= sl.program.discharge_end_v as f32 };
            if end {
                sl.state = DONE;
            }
        }
    }

    pub fn status(&self, i: usize) -> Status {
        let sl = &self.slots[i];
        let active = sl.state == CHARGING || sl.state == DISCHARGING;
        let ma = match sl.state {
            CHARGING => sl.program.charge_current,
            DISCHARGING => sl.program.discharge_current,
            _ => 0,
        };
        let temp = if active { 250 + ma as u32 * 20 / 1000 } else { 220 };
        Status {
            slot: i as u8,
            batt_type: sl.program.batt_type,
            mode: sl.program.mode,
            count: if active { 1 } else { 0 },
            state: sl.state,
            seconds: sl.secs as u32,
            mv: if sl.cell { sl.mv as u16 } else { 0 },
            ma,
            mah_tenths: (sl.mah * 10.0) as u32,
            temp_tenths: temp as u16,
            ir_mohm: if !sl.cell {
                0
            } else if protocol::is_li(sl.program.batt_type) {
                62
            } else {
                48
            },
        }
    }

    fn program_ev(&self, i: usize) -> Ev {
        let sl = &self.slots[i];
        Ev::Program { slot: i as u8, busy: sl.state == CHARGING || sl.state == DISCHARGING, program: sl.program.clone() }
    }

    /// What the charger announces when the link comes up.
    pub fn hello(&self) -> Vec<Ev> {
        let mut v = vec![Ev::Connected(Some(LinkKind::Ble("Demo charger".into())))];
        // Over Bluetooth the app cannot ask for the programs, so the demo hands them over.
        v.extend((0..4).map(|i| self.program_ev(i)));
        v
    }

    pub fn handle(&mut self, c: Cmd) -> Vec<Ev> {
        match c {
            Cmd::ReadProgram(s) if s < 4 => vec![self.program_ev(s as usize)],
            Cmd::WriteProgram(s, p) if s < 4 => {
                self.slots[s as usize].program = p;
                vec![Ev::WriteAck]
            }
            Cmd::Start(mask) => {
                for (i, sl) in self.slots.iter_mut().enumerate() {
                    if mask & (1 << i) != 0 && sl.cell {
                        let charging = sl.program.mode != protocol::MODE_DISCHARGE;
                        sl.state = if charging { CHARGING } else { DISCHARGING };
                        sl.secs = 0.0;
                        sl.mah = 0.0;
                        sl.mv = curve(&sl.program, charging, 0.0);
                    }
                }
                vec![]
            }
            Cmd::Stop(mask) => {
                for (i, sl) in self.slots.iter_mut().enumerate() {
                    if mask & (1 << i) != 0 {
                        sl.state = IDLE;
                    }
                }
                vec![]
            }
            Cmd::ReadSettings => vec![Ev::Settings(self.settings.clone()), self.version()],
            Cmd::ReadVersion => vec![self.version()],
            Cmd::WriteSettings(st) => {
                self.settings = st;
                vec![Ev::Done("Settings saved in the charger", true), Ev::Settings(self.settings.clone())]
            }
            Cmd::FactoryReset => vec![Ev::Done("Factory reset", true)],
            Cmd::CalibrationReset => vec![Ev::Done("Calibration reset", true)],
            Cmd::Flash { .. } => vec![Ev::Flash(FlashEv::Failed("Not available in the demo".into()))],
            _ => vec![],
        }
    }

    fn version(&self) -> Ev {
        Ev::Version { firmware: "1.27".into(), hardware: "2.20".into() }
    }
}

pub fn spawn(rx: Receiver<Cmd>, tx: Sender<Ev>, ctx: eframe::egui::Context) {
    std::thread::spawn(move || run(rx, tx, ctx));
}

fn run(rx: Receiver<Cmd>, tx: Sender<Ev>, ctx: eframe::egui::Context) {
    let send = |e: Ev| {
        let _ = tx.send(e);
        ctx.request_repaint();
    };
    let mut sim = Sim::new();
    for e in sim.hello() {
        send(e);
    }
    let mut last = Instant::now();
    loop {
        match rx.recv_timeout(TICK.saturating_sub(last.elapsed())) {
            Ok(c) => {
                for e in sim.handle(c) {
                    send(e);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            // The window left the demo: nobody listens any more.
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if last.elapsed() >= TICK {
            sim.step(last.elapsed().as_secs_f32() * SPEEDUP);
            last = Instant::now();
            for i in 0..4 {
                send(Ev::Status(sim.status(i)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_until_done(sim: &mut Sim, i: usize) -> bool {
        for _ in 0..20_000 {
            if sim.slots[i].state == DONE {
                return true;
            }
            sim.step(5.0);
        }
        false
    }

    #[test]
    fn charging_slot_gains_capacity_and_ends_done() {
        let mut sim = Sim::new();
        sim.step(60.0);
        let st = sim.status(0);
        assert_eq!(st.state, CHARGING);
        assert!(st.mah_tenths > 0);
        assert!(st.mv >= 1300 && st.mv <= 1480);
        assert!(run_until_done(&mut sim, 0));
        let st = sim.status(0);
        assert_eq!(st.ma, 0);
        assert!(st.mah_tenths >= 19_000);
    }

    #[test]
    fn discharging_slot_ends_done_at_cutoff() {
        let mut sim = Sim::new();
        assert!(run_until_done(&mut sim, 1));
        let st = sim.status(1);
        assert!(st.mv <= sim.slots[1].program.discharge_end_v);
        assert!(st.mv > 2900);
    }

    #[test]
    fn stop_makes_slot_idle_and_empty_slot_stays_idle() {
        let mut sim = Sim::new();
        sim.handle(Cmd::Stop(0b0001));
        assert_eq!(sim.status(0).state, IDLE);
        sim.handle(Cmd::Start(0b1001));
        assert_eq!(sim.status(0).state, CHARGING);
        assert_eq!(sim.status(3).state, IDLE);
        assert_eq!(sim.status(3).mv, 0);
    }

    #[test]
    fn written_program_is_read_back() {
        let mut sim = Sim::new();
        let mut p = Program::default();
        p.set_charge_current(1500);
        let ev = sim.handle(Cmd::WriteProgram(3, p.clone()));
        assert!(matches!(ev.as_slice(), [Ev::WriteAck]));
        match sim.handle(Cmd::ReadProgram(3)).pop() {
            Some(Ev::Program { slot: 3, program, .. }) => assert_eq!(program, p),
            _ => panic!("no program"),
        }
    }
}
