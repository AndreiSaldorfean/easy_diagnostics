//! libOBD2's ECU simulator (`ecu/`) on its own thread, at the far end of the
//! virtual line, with live-tweakable values.

use crate::backend::Protocol;
use crate::dtc::{Dtc, DtcStatus};
use crate::line::ffi::{Link, Role};
use crate::line::virtual_duplex::{FaultControl, Faults, VirtualEndpoint};
use crate::local::LinePeer;
use crate::ObdStatus;
use libobd2_sys as sys;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// libOBD2's ECU simulator keeps its response table in a C global
/// (`ecuResponses`), so only one simulated ECU may run per process.
static ECU_TABLE: Mutex<()> = Mutex::new(());

const SID_CURRENT_DATA: u8 = 0x01;
const PID_COOLANT_TEMP: u8 = 0x05;

/// Values the simulated ECU reports.
#[derive(Debug, Clone, PartialEq)]
pub struct SimState {
    /// Coolant temperature in °C when `warmup` is off.
    pub coolant_c: f64,
    /// Simulate a cold start warming up to ~90 °C, with sensor noise.
    pub warmup: bool,
    /// When false the ECU stays silent, to test timeouts.
    pub online: bool,
    /// Fault memory. The ECU also sets P0217 by itself when coolant passes
    /// [`OVERHEAT_C`].
    pub dtcs: Vec<Dtc>,
}

/// Coolant temperature at which the simulated ECU stores P0217 (overtemperature).
pub const OVERHEAT_C: f64 = 115.0;

/// Codes the simulator page offers to inject.
pub const SIM_DTC_PRESETS: [&str; 6] = ["P0118", "P0171", "P0300", "P0420", "P0562", "U0100"];

impl Default for SimState {
    fn default() -> Self {
        SimState { coolant_c: 20.0, warmup: true, online: true, dtcs: Vec::new() }
    }
}

/// Shared handle the UI uses to steer the simulated ECU.
#[derive(Clone)]
pub struct SimControls {
    state: Arc<Mutex<SimState>>,
    faults: FaultControl,
}

impl SimControls {
    pub fn get(&self) -> SimState {
        self.state.lock().unwrap().clone()
    }
    pub fn update(&self, f: impl FnOnce(&mut SimState)) {
        f(&mut self.state.lock().unwrap());
    }
    pub fn faults(&self) -> Faults {
        self.faults.get()
    }
    pub fn set_faults(&self, faults: Faults) {
        self.faults.set(faults);
    }
}

pub struct VirtualEcu {
    endpoint: VirtualEndpoint,
    controls: SimControls,
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl VirtualEcu {
    pub fn new(endpoint: VirtualEndpoint, faults: FaultControl) -> Self {
        VirtualEcu {
            endpoint,
            controls: SimControls { state: Arc::new(Mutex::new(SimState::default())), faults },
            cancel: Arc::new(AtomicBool::new(false)),
            thread: None,
        }
    }
}

impl LinePeer for VirtualEcu {
    fn start(&mut self, protocol: Protocol) {
        self.stop();
        if protocol != Protocol::Iso9141 {
            return;
        }
        self.endpoint.clear();
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        let endpoint = self.endpoint.clone();
        let state = self.controls.state.clone();
        self.thread = Some(
            std::thread::Builder::new()
                .name("virtual-ecu".into())
                .spawn(move || run_iso9141_ecu(endpoint, cancel, state))
                .expect("spawn virtual ECU"),
        );
    }

    fn stop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    fn controls(&self) -> Option<SimControls> {
        Some(self.controls.clone())
    }
}

impl Drop for VirtualEcu {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What the request hook needs; lives on the ECU thread's stack.
struct HookCtx {
    state: Arc<Mutex<SimState>>,
    started: Instant,
    rng: Mutex<fastrand::Rng>,
}

/// Called by `ECU_Listen` (on the ECU thread) after a request arrives and
/// before the answer goes out, so the answer carries the latest values.
unsafe extern "C" fn on_request(user: *mut std::ffi::c_void, _req: *const sys::obd_data_t) {
    let ctx = &*(user as *const HookCtx);
    let mut s = ctx.state.lock().unwrap();
    let coolant = apply_values(&s, ctx.started.elapsed(), &mut ctx.rng.lock().unwrap());
    if coolant >= OVERHEAT_C && !s.dtcs.iter().any(|d| d.code == "P0217") {
        s.dtcs.push(Dtc::new("P0217", DtcStatus::Stored));
    }
}

fn run_iso9141_ecu(endpoint: VirtualEndpoint, cancel: Arc<AtomicBool>, state: Arc<Mutex<SimState>>) {
    let _table = ECU_TABLE.lock().unwrap_or_else(|e| e.into_inner());
    let mut link = Link::new(Box::new(endpoint), cancel.clone(), Role::Ecu);
    let hook = HookCtx { state: state.clone(), started: Instant::now(), rng: Mutex::new(fastrand::Rng::new()) };
    // SAFETY: `hook` outlives the registration, which is removed before returning,
    // and ECU_TABLE keeps other simulated ECUs away from the C globals.
    unsafe { sys::ECU_SetRequestHook(Some(on_request), &hook as *const HookCtx as *mut _) };

    'session: while !cancel.load(Ordering::Relaxed) {
        if !state.lock().unwrap().online {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        // Waits (up to 5 s) for the tester's 5-baud wake-up.
        // SAFETY: ctx points into `link`, alive for the whole thread.
        if !ObdStatus::from(unsafe { sys::ECU_LibOBD2_Init(link.ctx()) }).is_ok() {
            continue;
        }
        while !link.is_cancelled() {
            if !state.lock().unwrap().online {
                continue 'session;
            }
            // Answers one request; returns an error after 5 s of silence, which is fine.
            let _ = unsafe { sys::ECU_Listen(link.ctx()) };
        }
    }

    unsafe { sys::ECU_SetRequestHook(None, std::ptr::null_mut()) };
}

/// Writes the current simulated values into the ECU's response table.
/// Returns the coolant temperature it reported.
fn apply_values(s: &SimState, uptime: Duration, rng: &mut fastrand::Rng) -> f64 {
    let coolant = if s.warmup {
        let t = uptime.as_secs_f64();
        let ambient = s.coolant_c.min(40.0);
        ambient + (90.0 - ambient) * (1.0 - (-t / 45.0).exp()) + (rng.f64() - 0.5) * 1.5
    } else {
        s.coolant_c
    };
    let a = (coolant.round() + 40.0).clamp(0.0, 255.0) as u8;
    unsafe {
        sys::ECU_SetResponseParam(SID_CURRENT_DATA, PID_COOLANT_TEMP, 0, 1, a);
        // A gently varying engine speed and bank 2 trim for live charts.
        let wave = uptime.as_secs_f64().sin();
        let rpm = ((1740.0 + 65.0 * wave) * 4.0) as u16;
        sys::ECU_SetResponseParam(SID_CURRENT_DATA, 0x0C, 0, 1, (rpm >> 8) as u8);
        sys::ECU_SetResponseParam(SID_CURRENT_DATA, 0x0C, 0, 2, rpm as u8);
        sys::ECU_SetResponseParam(SID_CURRENT_DATA, 0x08, 0, 1, (130.0 + 4.0 * wave) as u8);
        sys::ECU_SetResponseParam(SID_CURRENT_DATA, 0x09, 0, 1, 128);
    }
    coolant
}
