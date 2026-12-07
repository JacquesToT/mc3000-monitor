//! MC3000 USB-HID protocol.

use serde::{Deserialize, Serialize};

pub const VID: u16 = 0x0000;
pub const PID: u16 = 0x0001;

pub const CMD_WRITE: u8 = 0x11;
pub const CMD_READ_PROGRAM: u8 = 0x5F;
pub const CMD_STATUS: u8 = 0x55;
pub const CMD_START: u8 = 0x05;
pub const CMD_STOP: u8 = 0xFE;
pub const ACK_WRITE: u8 = 0xF0;
/// System data + machine info (FormLoader::timer3_Tick sends it with slot byte 4).
pub const CMD_SYSTEM: u8 = 0x5A;

pub const TYPE_NAMES: [&str; 10] = [
    "LiIon", "LiFe", "LiIo4.35", "NiMH", "NiCd", "NiZn", "Eneloop", "RAM", "LTO", "Na-ion",
];
pub const MAX_TYPE: u8 = 9;

/// What each battery type is (manual p.18-19).
pub const TYPE_HELP: [&str; 10] = [
    "Standard lithium-ion, 3.6/3.7 V nominal, charged CC-CV to 4.20 V.",
    "Lithium iron phosphate (LiFePO4), 3.2 V nominal; charges to 3.65 V, never below 2.0 V.",
    "High-voltage lithium-ion, 3.8 V nominal, charged up to 4.35 V. NOT for standard Li-ion cells!",
    "Nickel-metal hydride, 1.2 V nominal – the common AA/AAA rechargeable.",
    "Nickel-cadmium, 1.2 V nominal.",
    "Nickel-zinc, 1.65 V nominal; charges to 1.9 V, no trickle charge, not below 1.3 V.",
    "Low self-discharge NiMH (Eneloop); same algorithm as NiMH with adapted presets.",
    "Rechargeable alkaline (RAM), 1.5 V nominal; do not discharge deeper than 50 %.",
    "Lithium-titanate, 2.4 V nominal; very long life.",
    "Sodium-ion, about 3.0 V nominal; similar to Li-ion.",
];
pub const LI_MODES: [&str; 5] = ["Charge", "Refresh", "Storage", "Discharge", "Cycle"];
pub const NI_MODES: [&str; 5] = ["Charge", "Refresh", "Break-in", "Discharge", "Cycle"];
pub const CYCLE_MODES: [&str; 4] = ["C>D", "C>D>C", "D>C", "D>C>D"];

/// Error codes 128.. as the Android app names them (Config.status), in the manual's words.
pub const ERRORS: [&str; 13] = [
    "Input Volt Too Low",
    "Input Volt Too Hi",
    "Measurement chip 1 error",
    "Measurement chip 2 error",
    "Connection Break",
    "Check Voltage",
    "Capacity Cut",
    "Timer Cut",
    "SysTemp Too Hot",
    "BattTemp Cut",
    "Short Circuit",
    "Reverse Polarity",
    "Unknown error",
];

/// What to do about each error (manual p.35).
pub const ERROR_HELP: [&str; 13] = [
    "The input voltage is below the limit. Connect a proper power supply or lower the Input setting.",
    "The input voltage is above 18 V. Disconnect and connect a proper power supply.",
    "Internal measurement error. Unplug the charger from mains and try again.",
    "Internal measurement error. Unplug the charger from mains and try again.",
    "The battery connection of a busy slot was interrupted. Check the contacts and the battery's health.",
    "The battery voltage does not fit the program. Check the battery type (0.2 V – 5.0 V per slot).",
    "The capacity cut-off was reached. Set Capacity higher or OFF.",
    "The total time limit was reached. Set Cut time higher (< 24 h) or OFF.",
    "The charger is too hot. Stop all slots and let it cool off.",
    "The battery temperature limit was reached. Set Cut temperature higher or OFF.",
    "A slot is short-circuited.",
    "A battery is in the wrong way round.",
    "Unexpected internal error. Unplug the charger from mains.",
];

// Voltage tables per type (mV): LiIon, LiFe, LiIo4.35, NiMH, NiCd, NiZn, Eneloop, RAM, LTO, Na-ion.
// Na-ion from the manual's table (p.11) and the Android app (Constant.*_keep_voltage_ly_*).
pub const CHG_VOL_L: [u16; 10] = [4000, 3400, 4100, 1470, 1470, 1850, 1480, 1400, 2600, 3200];
pub const CHG_VOL_DEF: [u16; 10] = [4200, 3600, 4350, 1650, 1650, 1900, 1650, 1650, 2850, 4000];
pub const CHG_VOL_H: [u16; 10] = [4250, 3650, 4400, 1800, 1800, 1950, 1800, 1700, 2900, 4150];
pub const DCHG_VOL_L: [u16; 10] = [2500, 2000, 2650, 100, 100, 1000, 500, 700, 1500, 1500];
pub const DCHG_VOL_DEF: [u16; 10] = [3000, 2900, 3300, 900, 900, 1200, 900, 800, 1800, 2000];
pub const DCHG_VOL_H: [u16; 10] = [3650, 3150, 3750, 1100, 1100, 1300, 1000, 1300, 2250, 3500];
pub const STORE_VOL_L: [u16; 10] = [3650, 3150, 3750, 0, 0, 0, 0, 0, 2250, 3100];
pub const STORE_VOL_DEF: [u16; 10] = [3800, 3300, 3900, 0, 0, 0, 0, 0, 2400, 3100];
pub const STORE_VOL_H: [u16; 10] = [4000, 3400, 4100, 0, 0, 0, 0, 0, 2600, 3100];
pub const RST_VOL_L: [u16; 10] = [3980, 3380, 4080, 1300, 1300, 1500, 1300, 1400, 2580, 3180];
pub const RST_VOL_DEF: [u16; 10] = [4150, 3550, 4250, 1350, 1350, 1600, 1350, 1450, 2700, 3900];
pub const RST_VOL_H: [u16; 10] = [4180, 3580, 4330, 1450, 1450, 1880, 1450, 1500, 2830, 3980];

pub const MODE_STORAGE: u8 = 2;
pub const MODE_CYCLE: u8 = 4;

pub fn is_li(batt_type: u8) -> bool {
    batt_type < 3 || batt_type == 8 || batt_type == 9
}

/// Delta peak and trickle charge exist for NiMH, NiCd and Eneloop only (manual p.22-23).
pub fn has_peak(batt_type: u8) -> bool {
    matches!(batt_type, 3 | 4 | 6)
}

/// Which modes a battery type offers: Break_in is not available for NiZn (manual p.19).
pub fn mode_allowed(batt_type: u8, mode: u8) -> bool {
    !(mode == MODE_STORAGE && batt_type == 5)
}

/// What each mode does (manual p.19-20), by index for Li / Ni types.
pub fn mode_help(batt_type: u8, mode: u8) -> &'static str {
    match mode {
        0 => "Charges the battery with the right algorithm for its type. Quickest; does not measure capacity.",
        1 => "Charge, discharge, charge again (C>D>C, once), with rests in between. Reports the capacities; ends fully charged.",
        2 if is_li(batt_type) => "Brings a Li battery to its storage voltage (charging or discharging) for long-term storage.",
        2 => "Break_in (IEC 61951): discharge, 16 h charge at 0.1C, rest, discharge – verifies the rated capacity. Needs the nominal capacity.",
        3 => "Discharges only, then rests. Shows how much charge was left in the battery.",
        _ => "Repeats charge and discharge in the chosen order and number of cycles.",
    }
}

pub const MODE_BREAKIN: u8 = 2;
pub const MODE_DISCHARGE: u8 = 3;
pub const MODE_CHARGE: u8 = 0;
pub fn mode_names(batt_type: u8) -> &'static [&'static str; 5] {
    if is_li(batt_type) {
        &LI_MODES
    } else {
        &NI_MODES
    }
}

/// One slot program, in the charger's own units.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Program {
    pub batt_type: u8,
    pub capacity: u16,        // mAh
    pub mode: u8,
    pub charge_current: u16,  // mA
    pub discharge_current: u16, // mA
    pub discharge_end_v: u16, // mV (cut voltage)
    pub charge_end_v: u16,    // mV
    pub charge_end_current: u16, // mA
    pub discharge_end_current: u16, // mA
    pub cycle_count: u8,
    /// Rest after charging (C.RESTING).
    pub rest_min: u8,
    /// Rest after discharging (D.RESTING); older libraries had one rest time for both.
    #[serde(default = "default_rest")]
    pub d_rest_min: u8,
    pub cycle_mode: u8,
    pub peak_sense_mv: u8,
    pub trickle_ma: u16,
    pub restart_v: u16,       // mV (hold voltage)
    pub cut_temp_c: u8,
    pub cut_time_min: u16,
}

fn default_rest() -> u8 {
    10
}

impl Default for Program {
    fn default() -> Self {
        let t = 0;
        Program {
            batt_type: t,
            capacity: 2000,
            mode: 0,
            charge_current: 1000,
            discharge_current: 500,
            discharge_end_v: DCHG_VOL_DEF[t as usize],
            charge_end_v: CHG_VOL_DEF[t as usize],
            charge_end_current: 100,
            discharge_end_current: 250,
            cycle_count: 1,
            rest_min: 10,
            d_rest_min: 10,
            cycle_mode: 0,
            peak_sense_mv: 5,
            trickle_ma: 0,
            restart_v: RST_VOL_DEF[t as usize],
            cut_temp_c: 45,
            cut_time_min: 600,
        }
    }
}

pub struct Limits {
    pub charge_current: (u16, u16),
    pub discharge_current: (u16, u16),
    pub charge_end_v: (u16, u16),
    pub discharge_end_v: (u16, u16),
    pub restart_v: (u16, u16),
}

impl Program {
    pub fn limits(&self) -> Limits {
        let t = (self.batt_type.min(MAX_TYPE)) as usize;
        let storage = is_li(self.batt_type) && self.mode == MODE_STORAGE;
        Limits {
            // Manual p.20 and the Android app: 0.05-3.00 A charge, 0.05-2.00 A discharge.
            charge_current: (50, 3000),
            discharge_current: (50, 2000),
            charge_end_v: if storage {
                (STORE_VOL_L[t], STORE_VOL_H[t])
            } else {
                (CHG_VOL_L[t], CHG_VOL_H[t])
            },
            discharge_end_v: (DCHG_VOL_L[t], DCHG_VOL_H[t]),
            restart_v: (RST_VOL_L[t], RST_VOL_H[t]),
        }
    }

    /// Change the battery type the way the original editor does.
    pub fn set_type(&mut self, t: u8) {
        let t = t.min(MAX_TYPE);
        if t == self.batt_type {
            return;
        }
        self.batt_type = t;
        let i = t as usize;
        // Mode 2 is Storage (Li) or BreakIn (Ni): the original resets it to Charge on a type change.
        if self.mode == MODE_STORAGE {
            self.mode = 0;
        }
        self.charge_end_v = CHG_VOL_DEF[i];
        self.discharge_end_v = DCHG_VOL_DEF[i];
        if self.restart_v != 0 {
            self.restart_v = RST_VOL_DEF[i];
        }
        self.clamp();
    }

    pub fn set_mode(&mut self, m: u8) {
        let m = m.min(4);
        let was_storage = is_li(self.batt_type) && self.mode == MODE_STORAGE;
        self.mode = m;
        let now_storage = is_li(self.batt_type) && m == MODE_STORAGE;
        let i = self.batt_type.min(MAX_TYPE) as usize;
        if now_storage && !was_storage {
            self.charge_end_v = STORE_VOL_DEF[i];
        } else if was_storage && !now_storage {
            self.charge_end_v = CHG_VOL_DEF[i];
        }
        self.clamp();
    }

    pub fn set_charge_current(&mut self, ma: u16) {
        self.charge_current = ma;
        self.charge_end_current = if ma >= 200 { ma / 10 } else { 20 };
        self.clamp();
    }

    pub fn set_discharge_current(&mut self, ma: u16) {
        self.discharge_current = ma;
        self.discharge_end_current = if ma >= 40 { ma / 2 } else { 20 };
        self.clamp();
    }

    /// Keep every value inside the ranges the original editor allows.
    pub fn clamp(&mut self) {
        self.batt_type = self.batt_type.min(MAX_TYPE);
        self.mode = self.mode.min(4);
        if !mode_allowed(self.batt_type, self.mode) {
            self.mode = MODE_CHARGE;
        }
        let l = self.limits();
        let c = |v: u16, (lo, hi): (u16, u16)| v.clamp(lo, hi.max(lo));
        // 0 = OFF, else 100-50000 mAh (manual p.20); Break_in needs the nominal capacity.
        self.capacity = (self.capacity.min(50000) / 100) * 100;
        if self.capacity == 0 && !is_li(self.batt_type) && self.mode == MODE_BREAKIN {
            self.capacity = 2000;
        }
        self.charge_current = c(self.charge_current, l.charge_current) / 10 * 10;
        self.discharge_current = c(self.discharge_current, l.discharge_current) / 10 * 10;
        self.charge_end_v = c(self.charge_end_v, l.charge_end_v) / 10 * 10;
        self.discharge_end_v = c(self.discharge_end_v, l.discharge_end_v) / 10 * 10;
        // Restart voltage: 0 = OFF (the Android app's "specific off" value).
        if self.restart_v != 0 {
            self.restart_v = c(self.restart_v, l.restart_v) / 10 * 10;
        }
        self.charge_end_current = self.charge_end_current.min(self.charge_current) / 10 * 10;
        self.discharge_end_current =
            self.discharge_end_current.min(self.discharge_current) / 10 * 10;
        self.cycle_count = self.cycle_count.clamp(1, 99);
        self.rest_min = self.rest_min.min(240);
        self.d_rest_min = self.d_rest_min.min(240);
        self.cycle_mode = self.cycle_mode.min(3);
        self.peak_sense_mv = self.peak_sense_mv.min(20);
        self.trickle_ma = self.trickle_ma.min(300) / 10 * 10;
        // 0 = OFF, else 20-70 °C (manual spec sheet; Android app).
        if self.cut_temp_c != 0 {
            self.cut_temp_c = self.cut_temp_c.clamp(20, 70);
        }
        self.cut_time_min = self.cut_time_min.min(1440);
    }

    pub fn type_name(&self) -> &'static str {
        TYPE_NAMES[self.batt_type.min(MAX_TYPE) as usize]
    }

    pub fn mode_name(&self) -> &'static str {
        mode_names(self.batt_type)[self.mode.min(4) as usize]
    }

    pub fn summary(&self) -> String {
        let mut s = format!(
            "{}  {}  {:.2}A/-{:.2}A",
            self.type_name(),
            self.mode_name(),
            self.charge_current as f32 / 1000.0,
            self.discharge_current as f32 / 1000.0
        );
        if self.mode == MODE_CYCLE {
            s.push_str(&format!(
                "  {}× {}",
                self.cycle_count,
                CYCLE_MODES[self.cycle_mode.min(3) as usize]
            ));
        }
        s
    }
}

fn finish(buf: &mut [u8; 65], end: usize) {
    buf[2] = (end - 2) as u8;
    let sum: u32 = buf[3..end].iter().map(|&b| b as u32).sum();
    buf[end] = (sum & 0xFF) as u8;
    buf[end + 1] = 0xFF;
    buf[end + 2] = 0xFF;
}

/// A simple request for one slot (read program, read status).
pub fn slot_request(cmd: u8, slot: u8) -> [u8; 65] {
    let mut b = [0u8; 65];
    b[1] = 0x0F;
    b[3] = cmd;
    b[5] = slot;
    finish(&mut b, 6);
    b
}

/// Start (CMD_START) or stop (CMD_STOP) every slot.
pub fn start_stop(cmd: u8) -> [u8; 65] {
    let mut b = [0u8; 65];
    b[1] = 0x0F;
    b[3] = cmd;
    // Same bytes as the original: 0F 03 cmd 00 cmd FF FF
    finish(&mut b, 5);
    b
}

/// Write a program to a slot.
pub fn write_program(slot: u8, p: &Program) -> [u8; 65] {
    let mut b = [0u8; 65];
    b[1] = 0x0F;
    b[3] = CMD_WRITE;
    b[5] = slot;
    let mut i = 6;
    let mut put = |b: &mut [u8; 65], v: u8| {
        b[i] = v;
        i += 1;
    };
    let w = |v: u16| [(v >> 8) as u8, (v & 0xFF) as u8];
    put(&mut b, p.batt_type);
    for x in w(p.capacity) { put(&mut b, x) }
    put(&mut b, p.mode);
    for x in w(p.charge_current) { put(&mut b, x) }
    for x in w(p.discharge_current) { put(&mut b, x) }
    for x in w(p.discharge_end_v) { put(&mut b, x) }
    for x in w(p.charge_end_v) { put(&mut b, x) }
    for x in w(p.charge_end_current) { put(&mut b, x) }
    for x in w(p.discharge_end_current) { put(&mut b, x) }
    put(&mut b, p.cycle_count);
    put(&mut b, p.rest_min);
    put(&mut b, p.d_rest_min);
    put(&mut b, p.cycle_mode);
    put(&mut b, p.peak_sense_mv);
    put(&mut b, (p.trickle_ma / 10) as u8);
    put(&mut b, 0);
    put(&mut b, p.cut_temp_c);
    for x in w(p.cut_time_min) { put(&mut b, x) }
    for x in w(p.restart_v) { put(&mut b, x) }
    debug_assert_eq!(i, 34);
    finish(&mut b, 34);
    b
}

/// The device's 64 data bytes, re-indexed so `at(k)` matches the original's `inPacket[k]`
/// (which had the report id at index 0).
pub struct Reply<'a>(pub &'a [u8]);

impl Reply<'_> {
    pub fn at(&self, k: usize) -> u8 {
        if k == 0 {
            return 0;
        }
        self.0.get(k - 1).copied().unwrap_or(0)
    }
    pub fn w(&self, k: usize) -> u16 {
        ((self.at(k) as u16) << 8) | self.at(k + 1) as u16
    }
    pub fn cmd(&self) -> u8 {
        self.at(1)
    }
}

pub fn parse_program(r: &Reply) -> (u8, bool, Program) {
    let slot = r.at(2);
    let busy = r.at(3) > 0;
    let mut p = Program {
        batt_type: r.at(4),
        mode: r.at(5),
        capacity: r.w(6),
        charge_current: r.w(8),
        discharge_current: r.w(10),
        discharge_end_v: r.w(12),
        charge_end_v: r.w(14),
        charge_end_current: r.w(16),
        discharge_end_current: r.w(18),
        cycle_count: r.at(20),
        rest_min: r.at(21),
        d_rest_min: r.at(21),
        cycle_mode: r.at(22),
        peak_sense_mv: r.at(23),
        trickle_ma: r.at(24) as u16 * 10,
        restart_v: r.w(25),
        cut_temp_c: r.at(27),
        cut_time_min: r.w(28),
    };
    p.batt_type = p.batt_type.min(MAX_TYPE);
    p.mode = p.mode.min(4);
    (slot, busy, p)
}

#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
pub struct Status {
    pub slot: u8,
    pub batt_type: u8,
    pub mode: u8,
    pub count: u8,
    pub state: u8,
    pub seconds: u32,
    pub mv: u16,
    pub ma: u16,
    pub mah_tenths: u32,
    pub temp_tenths: u16,
    /// Internal resistance in mΩ (Bluetooth status only; 0 = not known).
    pub ir_mohm: u16,
}

impl Status {
    pub fn state_text(&self) -> String {
        match self.state {
            0 => "Idle".into(),
            1 => "Charging".into(),
            2 => "Discharging".into(),
            3 => "Resting".into(),
            4 => "Done".into(),
            s if s >= 128 => {
                let i = ((s - 128) as usize).min(ERRORS.len() - 1);
                format!("Error: {}", ERRORS[i])
            }
            s => format!("Status {s}"),
        }
    }
    pub fn is_error(&self) -> bool {
        self.state >= 128
    }
    pub fn error_help(&self) -> Option<&'static str> {
        if self.is_error() {
            Some(ERROR_HELP[((self.state - 128) as usize).min(ERROR_HELP.len() - 1)])
        } else {
            None
        }
    }
}

pub fn status_checksum_ok(r: &Reply) -> bool {
    let sum: u32 = (1..64).map(|k| r.at(k) as u32).sum();
    (sum & 0xFF) as u8 == r.at(64)
}

pub fn parse_status(r: &Reply) -> Status {
    Status {
        slot: r.at(2),
        batt_type: r.at(3),
        mode: r.at(4),
        count: r.at(5),
        state: r.at(6),
        seconds: r.w(7) as u32,
        mv: r.w(9),
        ma: r.w(11),
        mah_tenths: r.w(13) as u32 * 10 + r.at(25) as u32,
        temp_tenths: r.w(15) & 0x7FFF,
        ir_mohm: 0,
    }
}

// ---------- Bluetooth (observed on the charger; not in the Windows original) ----------

/// 20-byte status request: 0F 55 slot 00.. checksum(bytes 0..19).
pub fn ble_status_request(slot: u8) -> [u8; 20] {
    let mut b = [0u8; 20];
    b[0] = 0x0F;
    b[1] = CMD_STATUS;
    b[2] = slot;
    b[19] = (b[..19].iter().map(|&x| x as u32).sum::<u32>() & 0xFF) as u8;
    b
}

fn ble_sum(b: &[u8]) -> u8 {
    (b.iter().map(|&x| x as u32).sum::<u32>() & 0xFF) as u8
}

/// Start (0x05) or stop (0xFE) the slots in `mask` (bit 0 = slot 1 .. bit 3 = slot 4).
/// Android app: Config.startCharge / Config.stopCharge.
pub fn ble_start_stop(cmd: u8, mask: u8) -> [u8; 20] {
    let mut b = [0u8; 20];
    b[0] = 0x0F;
    b[1] = cmd;
    b[2] = mask;
    b[19] = ble_sum(&b[..19]);
    b
}

/// A program for the slots in `mask`, as the Android app builds it (AddActivity.save):
/// 40 bytes, sent as two 20-byte writes.
pub fn ble_program(mask: u8, p: &Program) -> [[u8; 20]; 2] {
    let mut b = [0u8; 40];
    let w = |b: &mut [u8; 40], i: usize, v: u16| {
        b[i] = (v >> 8) as u8;
        b[i + 1] = (v & 0xFF) as u8;
    };
    b[0] = 0x0F;
    b[1] = CMD_WRITE;
    b[2] = mask;
    b[3] = p.batt_type;
    b[4] = p.mode;
    w(&mut b, 5, p.capacity);
    w(&mut b, 7, p.charge_current);
    w(&mut b, 9, p.discharge_current);
    w(&mut b, 11, p.charge_end_v);
    w(&mut b, 13, p.discharge_end_v);
    w(&mut b, 15, p.charge_end_current);
    w(&mut b, 17, p.discharge_end_current);
    b[19] = p.rest_min; // rest after charge
    b[20] = p.cycle_count;
    b[21] = p.cycle_mode;
    // Peak sense and trickle only for NiMH, NiCd and Eneloop; 0 otherwise.
    if has_peak(p.batt_type) {
        b[22] = p.peak_sense_mv;
        b[23] = (p.trickle_ma / 10) as u8;
    }
    w(&mut b, 24, p.restart_v);
    b[26] = p.cut_temp_c;
    w(&mut b, 27, p.cut_time_min);
    b[29] = p.d_rest_min; // rest after discharge
    b[39] = ble_sum(&b[..39]);
    let mut out = [[0u8; 20]; 2];
    out[0].copy_from_slice(&b[..20]);
    out[1].copy_from_slice(&b[20..]);
    out
}

/// A 20-byte status notification: 0F 55 slot type mode count state time(2) mV(2) mA(2)
/// mAh(2) temp(1, whole °C) resistance(2, mΩ) flags checksum. Same offsets as the USB reply
/// up to the capacity (0x0F in place of the report id); the temperature is one byte.
pub fn ble_status(n: &[u8]) -> Option<Status> {
    if n.len() < 20 || n[0] != 0x0F || n[1] != CMD_STATUS {
        return None;
    }
    let sum = (n[..19].iter().map(|&x| x as u32).sum::<u32>() & 0xFF) as u8;
    if sum != n[19] {
        return None;
    }
    let r = Reply(&n[1..19]);
    let mut st = parse_status(&r);
    st.temp_tenths = n[15] as u16 * 10;
    st.ir_mohm = ((n[16] as u16) << 8) | n[17] as u16;
    Some(st)
}

// ---------- Charger settings over Bluetooth (Android app SettingFragment / BleThread) ----------

pub const CMD_VERSION: u8 = 0x57;
pub const CMD_GET_SETTINGS: u8 = 0x61;
pub const CMD_SET_SETTINGS: u8 = 0x63;
pub const CMD_FACTORY_RESET: u8 = 0x65;
pub const CMD_CALIBRATION_RESET: u8 = 0x66;

pub const BACKLIGHT: [&str; 6] = ["OFF", "Auto", "1 min", "3 min", "5 min", "Always on"];
pub const FAN_C: [&str; 10] = ["Auto", "OFF", "ON", "20 °C", "25 °C", "30 °C", "35 °C", "40 °C", "45 °C", "50 °C"];
pub const FAN_F: [&str; 10] = ["Auto", "OFF", "ON", "68 °F", "77 °F", "86 °F", "95 °F", "104 °F", "113 °F", "122 °F"];

/// The settings the charger shares over Bluetooth (a subset of its SETUP menu).
#[derive(Clone, Debug, PartialEq)]
pub struct ChargerSettings {
    pub fahrenheit: bool,
    pub system_beep: bool,
    pub backlight: u8,
    pub screensaver: bool,
    pub fan: u8,
    /// Lowest accepted input voltage, mV (10000-12000).
    pub input_min_mv: u16,
}

impl Default for ChargerSettings {
    fn default() -> Self {
        ChargerSettings { fahrenheit: false, system_beep: true, backlight: 1, screensaver: true, fan: 0, input_min_mv: 11000 }
    }
}

/// A 20-byte command with no data: 0F cmd 00.. checksum.
pub fn ble_simple(cmd: u8) -> [u8; 20] {
    let mut b = [0u8; 20];
    b[0] = 0x0F;
    b[1] = cmd;
    b[19] = ble_sum(&b[..19]);
    b
}

pub fn ble_set_settings(s: &ChargerSettings) -> [u8; 20] {
    let mut b = [0u8; 20];
    b[0] = 0x0F;
    b[1] = CMD_SET_SETTINGS;
    b[2] = s.fahrenheit as u8;
    b[3] = s.system_beep as u8;
    b[4] = s.backlight.min(5);
    b[5] = s.screensaver as u8;
    b[6] = s.fan.min(9);
    let mv = s.input_min_mv.clamp(10000, 12000);
    b[7] = (mv >> 8) as u8;
    b[8] = (mv & 0xFF) as u8;
    b[19] = ble_sum(&b[..19]);
    b
}

pub fn parse_ble_settings(n: &[u8]) -> Option<ChargerSettings> {
    if n.len() < 9 || n[0] != 0x0F || n[1] != CMD_GET_SETTINGS {
        return None;
    }
    Some(ChargerSettings {
        fahrenheit: n[2] != 0,
        system_beep: n[3] == 1,
        backlight: n[4].min(5),
        screensaver: n[5] == 1,
        fan: n[6].min(9),
        input_min_mv: ((n[7] as u16) << 8) | n[8] as u16,
    })
}

/// Firmware and hardware version from a 0x57 reply (BleThread: hex chars 28..34 = bytes 14..16).
pub fn parse_ble_version(n: &[u8]) -> Option<(String, String)> {
    if n.len() < 17 || n[0] != 0x0F || n[1] != CMD_VERSION {
        return None;
    }
    let fw = (n[14] as u32 * 100 + n[15] as u32) as f32 / 100.0;
    let hw = (n[16] as u32 * 10) as f32 / 100.0;
    Some((format!("{fw:.2}"), format!("{hw:.2}")))
}

/// Firmware and hardware version from a USB 0x5A reply (FormLoader::Get_System_Data):
/// machine info in inPacket[17..33], checksum = two's complement of the sum of [17..32).
/// Software version = in[28] + in[29]/100; hardware = in[30] (shown /10 like Bluetooth, estimated).
pub fn parse_usb_version(r: &Reply) -> Option<(String, String)> {
    if r.cmd() != CMD_SYSTEM {
        return None;
    }
    let sum = (17..32).fold(0u8, |a, k| a.wrapping_add(r.at(k)));
    if (!sum).wrapping_add(1) != r.at(32) {
        return None;
    }
    let fw = r.at(28) as f32 + r.at(29) as f32 / 100.0;
    let hw = r.at(30) as f32 / 10.0;
    Some((format!("{fw:.2}"), format!("{hw:.2}")))
}

/// What kind of cell a resting (idle) voltage points to. The MC3000 cannot measure the
/// chemistry, so this is only a guess from the nominal/charge voltages of manual p.11.
/// Returns (short text, battery types that fit). None below 0.2 V (empty slot).
pub fn guess_cell(mv: u16) -> Option<(&'static str, &'static [u8])> {
    Some(match mv {
        0..=199 => return None,
        200..=899 => ("deeply discharged cell – type unknown", &[]),
        900..=1499 => ("1.2 V cell: NiMH, Eneloop or NiCd", &[3, 4, 6]),
        1500..=1679 => ("1.5 V cell: RAM (rechargeable alkaline), or a NiZn that is low", &[7, 5]),
        1680..=1999 => ("NiZn (1.65 V)", &[5]),
        2000..=2599 => ("LTO (2.4 V), Na-ion or an over-discharged Li cell", &[8, 9]),
        2600..=3449 => ("LiFePO4 (3.2 V), Na-ion or an empty Li-ion", &[1, 9, 0, 2]),
        3450..=3649 => ("Li-ion, or a LiFePO4 that was just charged", &[0, 2, 1, 9]),
        3650..=4249 => ("Li-ion (3.6/3.7 V)", &[0, 2, 9]),
        4250..=4449 => ("Li-ion HV (LiIo4.35)", &[2]),
        _ => ("voltage too high – check the cell", &[]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_guess_from_voltage() {
        assert!(guess_cell(0).is_none());
        assert_eq!(guess_cell(1392).unwrap().1, &[3, 4, 6]); // the recorded NiMH AAA
        assert_eq!(guess_cell(3310).unwrap().1[0], 1); // LiFePO4 at rest
        assert_eq!(guess_cell(3900).unwrap().1[0], 0); // Li-ion half full
        assert_eq!(guess_cell(4330).unwrap().1, &[2]);
        assert!(guess_cell(1800).unwrap().1.contains(&5));
    }

    #[test]
    fn usb_version_reply() {
        // inPacket layout: [1]=0x5A, machine info from 17: "100083", type, encrypt, customer(2), lang, 1, 27, hw 10, 0, checksum.
        let mut inp = [0u8; 65];
        inp[1] = CMD_SYSTEM;
        inp[17..23].copy_from_slice(b"100083");
        inp[28] = 1;
        inp[29] = 27;
        inp[30] = 10;
        let sum = (17..32).fold(0u8, |a, k| a.wrapping_add(inp[k]));
        inp[32] = (!sum).wrapping_add(1);
        let r = Reply(&inp[1..]);
        assert_eq!(parse_usb_version(&r), Some(("1.27".into(), "1.00".into())));
        inp[32] ^= 1;
        assert_eq!(parse_usb_version(&Reply(&inp[1..])), None);
    }

    #[test]
    fn ble_status_roundtrip() {
        // Recorded from the charger (slot 4, idle NiMH AAA at 1.392 V, 23 °C).
        let n = [
            0x0F, 0x55, 0x03, 0x03, 0x00, 0x00, 0x00, 0x0E, 0xF7, 0x05, 0x70, 0x00, 0x00, 0x01, 0x94,
            0x17, 0x00, 0x77, 0x80, 0x87,
        ];
        let s = ble_status(&n).unwrap();
        assert_eq!((s.slot, s.batt_type, s.state, s.seconds, s.mv, s.ma), (3, 3, 0, 3831, 1392, 0));
        assert_eq!((s.mah_tenths, s.temp_tenths), (4040, 230));
        assert_eq!(ble_status_request(2)[19], 0x66);
        // Same bytes as the Android app's Config.startCharge(1) / stopCharge(15).
        assert_eq!(ble_start_stop(CMD_START, 1)[..3], [0x0F, 0x05, 0x01]);
        assert_eq!(ble_start_stop(CMD_START, 1)[19], 0x15);
        assert_eq!(ble_start_stop(CMD_STOP, 15)[19], ((0x0F + 0xFE + 0x0F) & 0xFF) as u8);
        let mut p = Program::default();
        p.set_type(3);
        let f = ble_program(8, &p);
        assert_eq!(&f[0][..5], &[0x0F, 0x11, 8, 3, p.mode]);
        assert_eq!(u16::from_be_bytes([f[0][11], f[0][12]]), p.charge_end_v);
        let all: u32 = f[0].iter().chain(f[1][..19].iter()).map(|&x| x as u32).sum();
        assert_eq!(f[1][19], (all & 0xFF) as u8);
    }

    #[test]
    fn settings_frames_match_android() {
        // SettingFragment.save: 0F 63 unit beep display screensaver fan input(2) .. sum(0..19).
        let s = ChargerSettings { fahrenheit: false, system_beep: true, backlight: 3, screensaver: false, fan: 6, input_min_mv: 11500 };
        let b = ble_set_settings(&s);
        assert_eq!(&b[..9], &[0x0F, 0x63, 0, 1, 3, 0, 6, 0x2C, 0xEC]);
        assert_eq!(b[19], ((0x0F + 0x63 + 1 + 3 + 6 + 0x2C + 0xEC) & 0xFF) as u8);
        // A 0x61 reply parses back to the same settings.
        let mut r = b;
        r[1] = CMD_GET_SETTINGS;
        assert_eq!(parse_ble_settings(&r), Some(s));
        assert_eq!(&ble_simple(CMD_FACTORY_RESET)[..2], &[0x0F, 0x65]);
        assert_eq!(ble_simple(CMD_GET_SETTINGS)[19], 0x70);
    }

    #[test]
    fn two_rest_times_and_off_values() {
        let mut p = Program::default();
        p.rest_min = 15;
        p.d_rest_min = 30;
        p.restart_v = 0;
        p.cut_temp_c = 0;
        p.capacity = 0;
        p.clamp();
        assert_eq!((p.restart_v, p.cut_temp_c, p.capacity), (0, 0, 0));
        let f = ble_program(1, &p);
        assert_eq!((f[0][19], f[1][9]), (15, 30));
        // Old library files without d_rest_min still load.
        let old = r#"{"batt_type":3,"capacity":2000,"mode":0,"charge_current":1000,"discharge_current":500,"discharge_end_v":900,"charge_end_v":1650,"charge_end_current":100,"discharge_end_current":250,"cycle_count":1,"rest_min":10,"cycle_mode":0,"peak_sense_mv":5,"trickle_ma":0,"restart_v":1350,"cut_temp_c":45,"cut_time_min":600}"#;
        let q: Program = serde_json::from_str(old).unwrap();
        assert_eq!(q.d_rest_min, 10);
    }

    #[test]
    fn start_matches_original_bytes() {
        let b = start_stop(CMD_START);
        assert_eq!(&b[..8], &[0x00, 0x0F, 0x03, 0x05, 0x00, 0x05, 0xFF, 0xFF]);
        let b = start_stop(CMD_STOP);
        assert_eq!(&b[..8], &[0x00, 0x0F, 0x03, 0xFE, 0x00, 0xFE, 0xFF, 0xFF]);
    }

    #[test]
    fn read_request_layout() {
        let b = slot_request(CMD_READ_PROGRAM, 2);
        assert_eq!(&b[..9], &[0, 0x0F, 4, 0x5F, 0, 2, 0x61, 0xFF, 0xFF]);
    }

    #[test]
    fn write_then_parse_roundtrip() {
        let mut p = Program::default();
        p.mode = MODE_CYCLE;
        p.cycle_count = 3;
        p.trickle_ma = 50;
        let b = write_program(1, &p);
        assert_eq!(b[2], 32);
        assert_eq!(b[3], CMD_WRITE);
        // Build a fake 0x5F reply with the same field order the original reads.
        let mut r = vec![0u8; 64];
        let mut set = |k: usize, v: u8| r[k - 1] = v;
        set(1, CMD_READ_PROGRAM);
        set(2, 1);
        set(4, p.batt_type);
        set(5, p.mode);
        let pairs = [
            (6, p.capacity), (8, p.charge_current), (10, p.discharge_current),
            (12, p.discharge_end_v), (14, p.charge_end_v), (16, p.charge_end_current),
            (18, p.discharge_end_current), (25, p.restart_v), (28, p.cut_time_min),
        ];
        for (k, v) in pairs {
            set(k, (v >> 8) as u8);
            set(k + 1, v as u8);
        }
        set(20, p.cycle_count);
        set(21, p.rest_min);
        set(22, p.cycle_mode);
        set(23, p.peak_sense_mv);
        set(24, (p.trickle_ma / 10) as u8);
        set(27, p.cut_temp_c);
        let (slot, _, q) = parse_program(&Reply(&r));
        assert_eq!(slot, 1);
        assert_eq!(q, p);
    }
}
