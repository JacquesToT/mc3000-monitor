//! Safety checks: warnings for a program and live alarms for a running slot.
//! Pure functions, no UI and no I/O.

use crate::protocol::{
    guess_cell, Program, Status, CHG_VOL_DEF, CHG_VOL_H, MAX_TYPE, MODE_CHARGE, MODE_DISCHARGE,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SafetySettings {
    /// Alarm above this temperature (°C).
    pub alarm_temp_c: u8,
    /// Warn when a program's current is above this many C of the capacity.
    pub max_c_rate: f32,
    /// Stop all slots on a temperature or voltage alarm.
    pub auto_stop: bool,
}

impl Default for SafetySettings {
    fn default() -> Self {
        SafetySettings { alarm_temp_c: 50, max_c_rate: 1.0, auto_stop: false }
    }
}

impl SafetySettings {
    /// Keep the values inside the ranges of the settings sliders.
    pub fn clamp(&mut self) {
        self.alarm_temp_c = self.alarm_temp_c.clamp(40, 70);
        self.max_c_rate = if self.max_c_rate.is_finite() { self.max_c_rate.clamp(0.5, 3.0) } else { 1.0 };
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarningKind {
    CellVoltageMismatch,
    ChargeRateHigh,
    DischargeRateHigh,
    CapacityOff,
    EndVoltageHigh,
    CutTempOff,
    CutTempAboveAlarm,
    CutTimeOff,
}

#[derive(Clone, Debug)]
pub struct Warning {
    pub kind: WarningKind,
    pub text: String,
}

fn type_index(p: &Program) -> usize {
    p.batt_type.min(MAX_TYPE) as usize
}

/// Warnings for a program, with the slot's measured status when there is one.
pub fn check_program(p: &Program, status: Option<&Status>, s: &SafetySettings) -> Vec<Warning> {
    let mut out = Vec::new();
    let mut warn = |kind, text: String| out.push(Warning { kind, text });
    let t = type_index(p);
    let charges = p.mode != MODE_DISCHARGE;
    let discharges = p.mode != MODE_CHARGE;

    if let Some(st) = status {
        if let Some((guess, types)) = guess_cell(st.mv) {
            if !types.is_empty() && !types.contains(&p.batt_type) {
                warn(
                    WarningKind::CellVoltageMismatch,
                    format!(
                        "Cell reads {:.2} V ({guess}), which does not fit this battery type. The charger cannot detect the chemistry, so check the cell",
                        st.mv as f32 / 1000.0
                    ),
                );
            }
        }
    }

    if p.capacity == 0 {
        warn(
            WarningKind::CapacityOff,
            "Capacity is OFF: there is no capacity limit and the C-rate cannot be checked".into(),
        );
    } else {
        let cap = p.capacity as f32;
        if charges && p.charge_current as f32 > s.max_c_rate * cap {
            warn(
                WarningKind::ChargeRateHigh,
                format!(
                    "Charge current {} mA is {:.1}C for a {} mAh cell (limit {:.1}C)",
                    p.charge_current,
                    p.charge_current as f32 / cap,
                    p.capacity,
                    s.max_c_rate
                ),
            );
        }
        if discharges && p.discharge_current as f32 > s.max_c_rate * cap {
            warn(
                WarningKind::DischargeRateHigh,
                format!(
                    "Discharge current {} mA is {:.1}C for a {} mAh cell (limit {:.1}C)",
                    p.discharge_current,
                    p.discharge_current as f32 / cap,
                    p.capacity,
                    s.max_c_rate
                ),
            );
        }
    }

    if charges && p.charge_end_v > CHG_VOL_DEF[t] {
        warn(
            WarningKind::EndVoltageHigh,
            format!(
                "Charge end voltage {} mV is above the standard {} mV for this type",
                p.charge_end_v, CHG_VOL_DEF[t]
            ),
        );
    }

    if p.cut_temp_c == 0 {
        warn(WarningKind::CutTempOff, "Cut temperature is OFF: the charger will not stop on heat".into());
    } else if p.cut_temp_c > s.alarm_temp_c {
        warn(
            WarningKind::CutTempAboveAlarm,
            format!(
                "Cut temperature {} °C is above the alarm temperature of {} °C",
                p.cut_temp_c, s.alarm_temp_c
            ),
        );
    }

    if p.cut_time_min == 0 {
        warn(WarningKind::CutTimeOff, "Cut time is OFF: the charger will not stop on time".into());
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlarmKind {
    TempHigh,
    VoltageHigh,
    ChargerError,
    ConnectionLost,
}

impl AlarmKind {
    /// Whether this alarm stops all slots when automatic stopping is on.
    pub fn auto_stops(self) -> bool {
        matches!(self, AlarmKind::TempHigh | AlarmKind::VoltageHigh)
    }
}

#[derive(Clone, Debug)]
pub struct Alarm {
    /// None for alarms that are not about one slot (a lost connection).
    pub slot: Option<usize>,
    pub kind: AlarmKind,
    pub text: String,
}

/// Alarms for one status measurement of one slot.
pub fn check_live(p: Option<&Program>, st: &Status, s: &SafetySettings) -> Vec<Alarm> {
    let mut out = Vec::new();
    let slot = Some(st.slot as usize);
    if st.is_error() {
        out.push(Alarm { slot, kind: AlarmKind::ChargerError, text: st.state_text() });
    }
    if matches!(st.state, 1..=3) {
        let mut limit = s.alarm_temp_c;
        if let Some(p) = p {
            if p.cut_temp_c != 0 {
                limit = limit.min(p.cut_temp_c);
            }
        }
        if st.temp_tenths != 0 && st.temp_tenths > limit as u16 * 10 {
            out.push(Alarm {
                slot,
                kind: AlarmKind::TempHigh,
                text: format!(
                    "Temperature {:.1} °C is above the limit of {} °C",
                    st.temp_tenths as f32 / 10.0,
                    limit
                ),
            });
        }
        // The program's battery type when it is known, otherwise the one the charger reports.
        let t = p.map_or(st.batt_type, |p| p.batt_type).min(MAX_TYPE) as usize;
        let max = CHG_VOL_H[t] + 50;
        if st.mv > max {
            out.push(Alarm {
                slot,
                kind: AlarmKind::VoltageHigh,
                text: format!("Voltage {} mV is above the limit of {} mV", st.mv, max),
            });
        }
    }
    out
}

/// The alarms that are showing, until the person dismisses them.
#[derive(Default)]
pub struct AlarmState {
    alarms: Vec<Alarm>,
}

impl AlarmState {
    /// Add alarms that are not active yet (per slot and kind). Returns true when all
    /// slots must be stopped now: automatic stopping is on and a new alarm asks for it.
    pub fn raise(&mut self, alarms: Vec<Alarm>, settings: &SafetySettings) -> bool {
        let mut stop = false;
        for a in alarms {
            if self.alarms.iter().any(|x| x.slot == a.slot && x.kind == a.kind) {
                continue;
            }
            if settings.auto_stop && a.kind.auto_stops() {
                stop = true;
            }
            self.alarms.push(a);
        }
        stop
    }

    pub fn active(&self) -> &[Alarm] {
        &self.alarms
    }

    pub fn dismiss_all(&mut self) {
        self.alarms.clear();
    }

    pub fn has(&self, slot: usize) -> bool {
        self.alarms.iter().any(|a| a.slot == Some(slot))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(w: &[Warning]) -> Vec<WarningKind> {
        w.iter().map(|w| w.kind).collect()
    }

    fn prog() -> Program {
        // Safe baseline: Li-ion 2000 mAh, 1000 mA charge, cut temp 45, cut time 600.
        Program::default()
    }

    fn st(state: u8, mv: u16, temp_tenths: u16) -> Status {
        Status { slot: 1, state, mv, temp_tenths, ..Default::default() }
    }

    #[test]
    fn baseline_has_no_warnings() {
        assert!(check_program(&prog(), None, &SafetySettings::default()).is_empty());
    }

    #[test]
    fn charge_rate_limit() {
        let s = SafetySettings::default(); // 1.0C
        let mut p = prog();
        p.charge_current = 2000; // exactly 1.0C
        assert!(!kinds(&check_program(&p, None, &s)).contains(&WarningKind::ChargeRateHigh));
        p.charge_current = 2001;
        assert!(kinds(&check_program(&p, None, &s)).contains(&WarningKind::ChargeRateHigh));
        // Discharge mode does not charge.
        p.set_mode(MODE_DISCHARGE);
        p.charge_current = 3000;
        assert!(!kinds(&check_program(&p, None, &s)).contains(&WarningKind::ChargeRateHigh));
    }

    #[test]
    fn discharge_rate_limit() {
        let s = SafetySettings::default();
        let mut p = prog();
        p.set_mode(MODE_DISCHARGE);
        p.discharge_current = 2000;
        assert!(!kinds(&check_program(&p, None, &s)).contains(&WarningKind::DischargeRateHigh));
        p.discharge_current = 2001;
        assert!(kinds(&check_program(&p, None, &s)).contains(&WarningKind::DischargeRateHigh));
        // Charge mode does not discharge.
        p.mode = MODE_CHARGE;
        assert!(!kinds(&check_program(&p, None, &s)).contains(&WarningKind::DischargeRateHigh));
    }

    #[test]
    fn capacity_off_suppresses_rate_checks() {
        let mut p = prog();
        p.capacity = 0;
        p.charge_current = 3000;
        p.discharge_current = 2000;
        p.set_mode(crate::protocol::MODE_CYCLE);
        let k = kinds(&check_program(&p, None, &SafetySettings::default()));
        assert!(k.contains(&WarningKind::CapacityOff));
        assert!(!k.contains(&WarningKind::ChargeRateHigh));
        assert!(!k.contains(&WarningKind::DischargeRateHigh));
    }

    #[test]
    fn end_voltage_limit() {
        let s = SafetySettings::default();
        let mut p = prog();
        p.charge_end_v = CHG_VOL_DEF[0];
        assert!(!kinds(&check_program(&p, None, &s)).contains(&WarningKind::EndVoltageHigh));
        p.charge_end_v = CHG_VOL_DEF[0] + 1;
        assert!(kinds(&check_program(&p, None, &s)).contains(&WarningKind::EndVoltageHigh));
        p.set_mode(MODE_DISCHARGE);
        assert!(!kinds(&check_program(&p, None, &s)).contains(&WarningKind::EndVoltageHigh));
    }

    #[test]
    fn cut_temperature_rules() {
        let s = SafetySettings::default(); // alarm 50
        let mut p = prog();
        p.cut_temp_c = 50;
        assert!(check_program(&p, None, &s).is_empty());
        p.cut_temp_c = 51;
        assert!(kinds(&check_program(&p, None, &s)).contains(&WarningKind::CutTempAboveAlarm));
        p.cut_temp_c = 0;
        let k = kinds(&check_program(&p, None, &s));
        assert!(k.contains(&WarningKind::CutTempOff));
        assert!(!k.contains(&WarningKind::CutTempAboveAlarm));
    }

    #[test]
    fn cut_time_off() {
        let mut p = prog();
        p.cut_time_min = 1;
        assert!(check_program(&p, None, &SafetySettings::default()).is_empty());
        p.cut_time_min = 0;
        assert_eq!(kinds(&check_program(&p, None, &SafetySettings::default())), vec![WarningKind::CutTimeOff]);
    }

    #[test]
    fn cell_voltage_mismatch() {
        let s = SafetySettings::default();
        let p = prog(); // type 0, Li-ion
        let k = |mv| kinds(&check_program(&p, Some(&st(0, mv, 0)), &s));
        assert!(k(3700).is_empty()); // fits Li-ion
        assert!(k(0).is_empty()); // empty slot
        assert!(k(1300).contains(&WarningKind::CellVoltageMismatch)); // NiMH-like voltage
        assert!(k(899).is_empty()); // no type guess, no warning
        assert!(k(900).contains(&WarningKind::CellVoltageMismatch));
        assert!(k(1499).contains(&WarningKind::CellVoltageMismatch));
    }

    #[test]
    fn live_temperature() {
        let s = SafetySettings::default(); // 50 °C
        let mut p = prog();
        p.cut_temp_c = 0;
        let t = |state, temp| check_live(Some(&p), &st(state, 3700, temp), &s).iter().any(|a| a.kind == AlarmKind::TempHigh);
        assert!(!t(1, 500));
        assert!(t(1, 501));
        assert!(t(2, 501));
        assert!(t(3, 501));
        assert!(!t(0, 600)); // idle
        assert!(!t(4, 600)); // done
        assert!(!t(1, 0)); // no sensor value
        // Program cut temperature below the alarm temperature wins.
        p.cut_temp_c = 45;
        assert!(check_live(Some(&p), &st(1, 3700, 451), &s).iter().any(|a| a.kind == AlarmKind::TempHigh));
        assert!(!check_live(Some(&p), &st(1, 3700, 450), &s).iter().any(|a| a.kind == AlarmKind::TempHigh));
        // Without a program only the alarm temperature counts.
        assert!(check_live(None, &st(1, 3700, 451), &s).is_empty());
    }

    #[test]
    fn live_voltage() {
        let s = SafetySettings::default();
        let p = prog(); // CHG_VOL_H[0] = 4250, limit 4300
        let v = |state, mv| check_live(Some(&p), &st(state, mv, 0), &s).iter().any(|a| a.kind == AlarmKind::VoltageHigh);
        assert!(!v(1, 4300));
        assert!(v(1, 4301));
        assert!(!v(0, 4500)); // idle
        assert!(!v(4, 4500)); // done
        // Without a program the battery type the charger reports counts.
        let no_prog = |batt_type, mv| {
            let st = Status { batt_type, ..st(1, mv, 0) };
            check_live(None, &st, &s).iter().any(|a| a.kind == AlarmKind::VoltageHigh)
        };
        assert!(!no_prog(0, 4300));
        assert!(no_prog(0, 4301));
        assert!(!no_prog(3, 1850)); // NiMH: 1800 + 50 mV
        assert!(no_prog(3, 1851));
    }

    #[test]
    fn live_charger_error() {
        let a = check_live(None, &st(129, 0, 0), &SafetySettings::default());
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].kind, AlarmKind::ChargerError);
        assert_eq!(a[0].slot, Some(1));
        assert_eq!(a[0].text, st(129, 0, 0).state_text());
    }

    #[test]
    fn alarm_state_raises_once() {
        let on = SafetySettings { auto_stop: true, ..Default::default() };
        let alarm = |slot, kind| Alarm { slot: Some(slot), kind, text: String::new() };
        let mut a = AlarmState::default();
        assert!(a.raise(vec![alarm(0, AlarmKind::TempHigh)], &on));
        assert!(!a.raise(vec![alarm(0, AlarmKind::TempHigh)], &on));
        assert_eq!(a.active().len(), 1);
        assert!(a.has(0) && !a.has(1));
        // A different slot is a new alarm.
        assert!(a.raise(vec![alarm(1, AlarmKind::TempHigh)], &on));
        a.dismiss_all();
        assert!(a.active().is_empty());
        assert!(a.raise(vec![alarm(0, AlarmKind::TempHigh)], &on));
    }

    #[test]
    fn alarm_state_stop_rules() {
        let alarm = |kind| Alarm { slot: Some(0), kind, text: String::new() };
        // Auto-stop off: never.
        let mut a = AlarmState::default();
        assert!(!a.raise(vec![alarm(AlarmKind::TempHigh)], &SafetySettings::default()));
        // Auto-stop on, but the alarm kind does not stop.
        let on = SafetySettings { auto_stop: true, ..Default::default() };
        let mut a = AlarmState::default();
        assert!(!a.raise(vec![alarm(AlarmKind::ChargerError)], &on));
        assert!(a.raise(vec![alarm(AlarmKind::VoltageHigh)], &on));
    }

    #[test]
    fn clamp_keeps_ranges() {
        let mut s = SafetySettings { alarm_temp_c: 10, max_c_rate: 9.0, auto_stop: false };
        s.clamp();
        assert_eq!((s.alarm_temp_c, s.max_c_rate), (40, 3.0));
        s.alarm_temp_c = 99;
        s.max_c_rate = 0.1;
        s.clamp();
        assert_eq!((s.alarm_temp_c, s.max_c_rate), (70, 0.5));
    }
}
