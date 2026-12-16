//! Bluetooth LE link to the charger (macOS CoreBluetooth via btleplug).
//!
//! The Windows original has no Bluetooth, so the service, characteristic and frame layout
//! used here are ESTIMATED. Only reading live status is done
//! over this link; programs and start/stop stay on USB until the layout is confirmed.

use btleplug::api::{Central, CentralEvent, CentralState, Characteristic, Manager as _, Peripheral as _, ScanFilter, WriteType};
use btleplug::platform::{Adapter, Manager, Peripheral, PeripheralId};
use futures::StreamExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Duration;
use tokio::runtime::Runtime;
use uuid::Uuid;

/// HM-10 style UART service/characteristic used by the MC3000 (estimated).
pub const SERVICE: Uuid = Uuid::from_u128(0x0000ffe0_0000_1000_8000_00805f9b34fb);
pub const CHAR: Uuid = Uuid::from_u128(0x0000ffe1_0000_1000_8000_00805f9b34fb);

pub struct Ble {
    pub name: String,
    peripheral: Peripheral,
    ch: Characteristic,
    pub rx: Receiver<Vec<u8>>,
    alive: Arc<AtomicBool>,
}

fn looks_like_charger(name: &str, services: &[Uuid]) -> bool {
    let n = name.to_ascii_lowercase();
    services.contains(&SERVICE) && (n.contains("mc3000") || n.contains("charger") || n.contains("skyrc"))
        || n.contains("mc3000")
        || n.contains("skyrc")
}

/// CoreBluetooth needs a moment after start-up; scanning before it is powered on finds nothing.
async fn wait_powered(adapter: &btleplug::platform::Adapter) -> CentralState {
    let mut st = CentralState::Unknown;
    for _ in 0..50 {
        st = adapter.adapter_state().await.unwrap_or(CentralState::Unknown);
        if st == CentralState::PoweredOn {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    st
}

/// The one Bluetooth adapter of this process. btleplug starts a CoreBluetooth thread for
/// every `Manager` and never stops it, so making a new one per connection attempt leaked a
/// thread (and a CoreBluetooth manager) every few seconds while the charger was off.
static ADAPTER: tokio::sync::OnceCell<Adapter> = tokio::sync::OnceCell::const_new();

async fn adapter() -> Result<Adapter, String> {
    ADAPTER
        .get_or_try_init(|| async {
            let manager = Manager::new().await.map_err(|e| format!("Bluetooth not available: {e}"))?;
            manager.adapters().await.map_err(|e| e.to_string())?.into_iter().next().ok_or_else(|| "No Bluetooth adapter found".to_string())
        })
        .await
        .cloned()
}

/// The peripheral an advertisement event is about.
fn advertiser(ev: CentralEvent) -> Option<PeripheralId> {
    match ev {
        CentralEvent::DeviceDiscovered(id) | CentralEvent::DeviceUpdated(id) => Some(id),
        CentralEvent::ManufacturerDataAdvertisement { id, .. }
        | CentralEvent::ServiceDataAdvertisement { id, .. }
        | CentralEvent::ServicesAdvertisement { id, .. } => Some(id),
        _ => None,
    }
}

/// Scan for up to `scan` and connect to the first charger found.
pub fn connect(rt: &Runtime, scan: Duration) -> Result<Ble, String> {
    rt.block_on(async {
        let adapter = adapter().await?;
        match wait_powered(&adapter).await {
            CentralState::PoweredOn => {}
            CentralState::PoweredOff => return Err("Bluetooth is turned off on this Mac".into()),
            CentralState::Unknown => {
                return Err("Bluetooth is not available – allow MC3000 Monitor in System Settings › Privacy & Security › Bluetooth".into())
            }
        }
        // The adapter is kept, and it remembers every device it ever saw: only a device that
        // advertises during this scan counts, so a charger that was switched off is not "found".
        let mut events = adapter.events().await.map_err(|e| e.to_string())?;
        adapter.start_scan(ScanFilter::default()).await.map_err(|e| format!("Scan failed: {e}"))?;
        let deadline = tokio::time::Instant::now() + scan;
        let mut found: Option<(Peripheral, String)> = None;
        while found.is_none() {
            let Ok(Some(ev)) = tokio::time::timeout_at(deadline, events.next()).await else { break };
            let Some(id) = advertiser(ev) else { continue };
            let Ok(p) = adapter.peripheral(&id).await else { continue };
            if let Ok(Some(props)) = p.properties().await {
                let name = props.local_name.clone().unwrap_or_default();
                if looks_like_charger(&name, &props.services) {
                    found = Some((p, if name.is_empty() { "MC3000".into() } else { name }));
                }
            }
        }
        drop(events);
        let _ = adapter.stop_scan().await;
        let (peripheral, name) = found.ok_or("No MC3000 found via Bluetooth")?;
        // CoreBluetooth never gives up on a connect by itself.
        match tokio::time::timeout(Duration::from_secs(6), peripheral.connect()).await {
            Ok(r) => r.map_err(|e| format!("Connect failed: {e}"))?,
            Err(_) => {
                let _ = tokio::time::timeout(Duration::from_secs(2), peripheral.disconnect()).await;
                return Err("Connect failed: no answer (timed out)".into());
            }
        }
        match tokio::time::timeout(Duration::from_secs(6), peripheral.discover_services()).await {
            Ok(r) => r.map_err(|e| format!("Reading services failed: {e}"))?,
            Err(_) => {
                let _ = tokio::time::timeout(Duration::from_secs(2), peripheral.disconnect()).await;
                return Err("Reading services failed: no answer (timed out)".into());
            }
        }
        let ch = peripheral
            .characteristics()
            .into_iter()
            .find(|c| c.uuid == CHAR)
            .ok_or("The charger does not have the expected Bluetooth channel (FFE1)")?;
        peripheral.subscribe(&ch).await.map_err(|e| format!("Subscribe failed: {e}"))?;
        let mut stream = peripheral.notifications().await.map_err(|e| e.to_string())?;
        let (tx, rx) = channel();
        let alive = Arc::new(AtomicBool::new(true));
        let a = alive.clone();
        tokio::spawn(async move {
            while let Some(n) = stream.next().await {
                if tx.send(n.value).is_err() {
                    break;
                }
            }
            a.store(false, Ordering::SeqCst);
        });
        Ok(Ble { name, peripheral, ch, rx, alive })
    })
}

impl Ble {
    pub fn write(&self, rt: &Runtime, data: &[u8]) -> Result<(), String> {
        // When the charger is switched off, macOS may never answer the write: don't wait for ever.
        rt.block_on(async {
            match tokio::time::timeout(Duration::from_secs(2), self.peripheral.write(&self.ch, data, WriteType::WithoutResponse)).await {
                Ok(r) => r.map_err(|e| e.to_string()),
                Err(_) => Err("no answer (timed out)".to_string()),
            }
        })
    }

    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub fn disconnect(self, rt: &Runtime) {
        let _ = rt.block_on(async { tokio::time::timeout(Duration::from_secs(2), self.peripheral.disconnect()).await });
    }
}

/// Diagnostic run (`--ble-scan <file>`): list nearby devices, connect to the charger, list its
/// services, send status requests and record every notification. Written as text to `out`.
/// Only commands the original uses to READ (status, system, program) may be probed.
pub const PROBE_ALLOWED: [u8; 5] = [0x55, 0x57, 0x5A, 0x5F, 0x61];

pub fn diagnose(out: &std::path::Path, probes: &[(u8, u8)]) {
    let mut log = String::new();
    let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build() {
        Ok(r) => r,
        Err(e) => {
            let _ = std::fs::write(out, format!("runtime: {e}"));
            return;
        }
    };
    let res: Result<(), String> = rt.block_on(async {
        let manager = Manager::new().await.map_err(|e| e.to_string())?;
        let adapter = manager.adapters().await.map_err(|e| e.to_string())?.into_iter().next().ok_or("no adapter")?;
        let st = wait_powered(&adapter).await;
        log.push_str(&format!("adapter state: {st:?}\n"));
        adapter.start_scan(ScanFilter::default()).await.map_err(|e| e.to_string())?;
        tokio::time::sleep(Duration::from_secs(10)).await;
        let _ = adapter.stop_scan().await;
        let mut target: Option<Peripheral> = None;
        for p in adapter.peripherals().await.unwrap_or_default() {
            if let Ok(Some(pr)) = p.properties().await {
                let name = pr.local_name.clone().unwrap_or_default();
                log.push_str(&format!(
                    "dev name={:?} rssi={:?} services={:?} manuf={:?}\n",
                    name,
                    pr.rssi,
                    pr.services,
                    pr.manufacturer_data.iter().map(|(k, v)| format!("{k:04x}:{}", v.iter().map(|b| format!("{b:02x}")).collect::<String>())).collect::<Vec<_>>()
                ));
                if target.is_none() && looks_like_charger(&name, &pr.services) {
                    target = Some(p.clone());
                }
            }
        }
        let p = target.ok_or("no charger found")?;
        p.connect().await.map_err(|e| format!("connect: {e}"))?;
        p.discover_services().await.map_err(|e| e.to_string())?;
        for s in p.services() {
            log.push_str(&format!("service {}\n", s.uuid));
            for c in &s.characteristics {
                log.push_str(&format!("  char {} props={:?}\n", c.uuid, c.properties));
            }
        }
        let chars = p.characteristics();
        for c in chars.iter().filter(|c| c.properties.contains(btleplug::api::CharPropFlags::NOTIFY)) {
            let r = p.subscribe(c).await;
            log.push_str(&format!("subscribe {} -> {:?}\n", c.uuid, r.err()));
        }
        let mut stream = p.notifications().await.map_err(|e| e.to_string())?;
        let ch = chars.iter().find(|c| c.uuid == CHAR).cloned();
        let start = tokio::time::Instant::now();
        let mut slot = 0u8;
        let mut next = start;
        let mut k = 0usize;
        while start.elapsed() < Duration::from_secs(if probes.is_empty() { 8 } else { probes.len() as u64 + 2 }) {
            if tokio::time::Instant::now() >= next {
                if let Some(ch) = &ch {
                    let req = if probes.is_empty() {
                        crate::protocol::ble_status_request(slot)
                    } else if let Some(&(cmd, sl)) = probes.get(k) {
                        k += 1;
                        let mut b = crate::protocol::ble_status_request(sl);
                        b[1] = cmd;
                        b[19] = (b[..19].iter().map(|&x| x as u32).sum::<u32>() & 0xFF) as u8;
                        b
                    } else {
                        next += Duration::from_secs(60);
                        continue;
                    };
                    let r = p.write(ch, &req, WriteType::WithoutResponse).await;
                    log.push_str(&format!("{:>5}ms -> {} {:?}\n", start.elapsed().as_millis(), hexs(&req), r.err()));
                }
                slot = (slot + 1) % 4;
                next += Duration::from_millis(if probes.is_empty() { 500 } else { 1000 });
            }
            if let Ok(Some(n)) = tokio::time::timeout(Duration::from_millis(50), stream.next()).await {
                log.push_str(&format!("{:>5}ms <- {} {}\n", start.elapsed().as_millis(), n.uuid, hexs(&n.value)));
            }
        }
        let _ = p.disconnect().await;
        Ok(())
    });
    if let Err(e) = res {
        log.push_str(&format!("ERROR: {e}\n"));
    }
    let _ = std::fs::write(out, log);
}

fn hexs(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod leak_tests {
    /// Repeated scans must not start a new CoreBluetooth thread each time. Needs Bluetooth.
    #[test]
    #[ignore]
    fn repeated_scans_keep_one_bluetooth_thread() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let threads = || {
            let out = std::process::Command::new("ps").args(["-M", "-p", &std::process::id().to_string()]).output().unwrap();
            String::from_utf8_lossy(&out.stdout).lines().count()
        };
        let _ = super::connect(&rt, std::time::Duration::from_millis(300)).map(|b| b.disconnect(&rt));
        let before = threads();
        for _ in 0..8 {
            let _ = super::connect(&rt, std::time::Duration::from_millis(300)).map(|b| b.disconnect(&rt));
        }
        let after = threads();
        assert!(after <= before + 1, "threads grew from {before} to {after}");
    }
}
