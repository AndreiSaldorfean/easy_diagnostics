//! One behaviour suite, run against every backend that is available.
//!
//! Always: the virtual K-line with libOBD2's ECU simulator, and an adapter
//! (bridge protocol) whose far end serves that same virtual ECU.
//! With hardware: set `DIAG_TEST_SERIAL=/dev/ttyUSB0` (K-line cable) or
//! `DIAG_TEST_ADAPTER=/dev/ttyACM0` (libOBD2 adapter firmware).

use diag_core::adapter::{self, AdapterBackend};
use diag_core::backend::{self, BackendConfig, DiagBackend, Protocol, Service, Value};
use diag_core::line::{Dir, TapEvent};
use diag_core::{DiagError, Dtc, DtcStatus, Session};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The C ECU simulator has one global response table, so tests that use it run one at a time.
static SERIAL: Mutex<()> = Mutex::new(());
fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// VIN the ECU simulator answers with (`ecu/app/ecu_libobd2_service_requests.h`).
const SIM_VIN: &str = "WVWZZZ1JZXW000001";

fn suite(name: &str, mut b: Box<dyn DiagBackend>, simulated: bool) {
    let frames: Arc<Mutex<Vec<TapEvent>>> = Arc::default();
    {
        let frames = frames.clone();
        b.set_frame_tap(Some(Arc::new(move |e| frames.lock().unwrap().push(e))));
    }

    assert!(matches!(b.request(Service::Vin), Err(DiagError::NotConnected)), "{name}: request before connect");

    let info = b.connect(Protocol::Iso9141).unwrap_or_else(|e| panic!("{name}: connect failed: {e}"));
    assert_eq!(info.protocol, Protocol::Iso9141);

    let vin = b.request(Service::Vin).unwrap_or_else(|e| panic!("{name}: VIN: {e}"));
    let Value::Text(vin) = vin else { panic!("{name}: VIN is not text") };
    assert!(!vin.is_empty(), "{name}: empty VIN");

    let cal = b.request(Service::CalId).unwrap_or_else(|e| panic!("{name}: CALID: {e}"));
    assert!(matches!(cal, Value::Text(_)));

    let temp = b.request(Service::CoolantTemp).unwrap_or_else(|e| panic!("{name}: coolant: {e}"));
    let Value::Number { value, unit } = temp else { panic!("{name}: coolant is not a number") };
    assert_eq!(unit, "°C");
    assert!((-40.0..=215.0).contains(&value), "{name}: coolant {value} out of range");

    match b.read_dtcs() {
        Ok(list) if simulated => assert!(list.is_empty(), "{name}: fresh simulator has no codes: {list:?}"),
        Ok(_) => {}
        Err(DiagError::Unsupported(_)) if !simulated => {}
        Err(e) => panic!("{name}: read DTCs: {e}"),
    }

    if simulated {
        assert_eq!(vin, SIM_VIN, "{name}");
        let f = frames.lock().unwrap();
        assert!(f.iter().any(|e| e.dir == Dir::Tx), "{name}: no TX frames tapped");
        assert!(f.iter().any(|e| e.dir == Dir::Rx && e.byte == 0x55), "{name}: sync byte not tapped");
    }

    b.disconnect().unwrap();
    assert!(matches!(b.request(Service::Vin), Err(DiagError::NotConnected)), "{name}: request after disconnect");
}

#[test]
fn virtual_backend() {
    let _g = serial();
    let b = backend::open(&BackendConfig::Virtual { echo: false }).unwrap();
    assert!(b.capabilities().simulated);
    suite("virtual", b, true);
}

#[test]
fn virtual_backend_with_kline_echo() {
    let _g = serial();
    suite("virtual+echo", backend::open(&BackendConfig::Virtual { echo: true }).unwrap(), true);
}

#[test]
fn adapter_backend_against_in_process_adapter() {
    let _g = serial();
    let (host, mut dev) = adapter::pipe();
    let stop = Arc::new(AtomicBool::new(false));
    let server = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut inner = backend::open(&BackendConfig::Virtual { echo: false }).unwrap();
            // Ends with an error once the host drops its end of the pipe; that is expected.
            let _ = adapter::serve(inner.as_mut(), &mut dev, "fake-adapter", &stop);
        })
    };
    let b = Box::new(AdapterBackend::new(host, "pipe"));
    suite("adapter", b, true);
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
}

#[test]
fn silent_ecu_times_out_with_a_readable_error() {
    let _g = serial();
    let mut b = backend::open(&BackendConfig::Virtual { echo: false }).unwrap();
    b.sim().unwrap().update(|s| s.online = false);
    let err = b.connect(Protocol::Iso9141).unwrap_err();
    assert!(err.to_string().contains("sync"), "unexpected error: {err}");
}

#[test]
fn sim_value_reaches_the_tester() {
    let _g = serial();
    let mut b = backend::open(&BackendConfig::Virtual { echo: false }).unwrap();
    b.sim().unwrap().update(|s| {
        s.warmup = false;
        s.coolant_c = 87.0;
    });
    b.connect(Protocol::Iso9141).unwrap();
    assert_eq!(b.request(Service::CoolantTemp).unwrap(), Value::Number { value: 87.0, unit: "°C" });
    b.sim().unwrap().update(|s| s.coolant_c = -12.0);
    assert_eq!(b.request(Service::CoolantTemp).unwrap(), Value::Number { value: -12.0, unit: "°C" });
}

#[test]
fn line_faults_surface_as_uart_errors() {
    let _g = serial();
    let mut b = backend::open(&BackendConfig::Virtual { echo: false }).unwrap();
    b.connect(Protocol::Iso9141).unwrap();
    let sim = b.sim().unwrap();
    sim.set_faults(diag_core::line::virtual_duplex::Faults { parity_pct: 100.0, ..Default::default() });
    let err = b.request(Service::CoolantTemp).unwrap_err();
    assert!(err.to_string().contains("parity"), "unexpected error: {err}");

    // The link recovers once the line is clean again.
    sim.set_faults(Default::default());
    std::thread::sleep(Duration::from_millis(300)); // let the ECU finish its answer
    assert!(b.request(Service::CoolantTemp).is_ok());
}

#[test]
fn session_disconnect_aborts_a_hanging_connect() {
    let _g = serial();
    let s = Session::start(&BackendConfig::Virtual { echo: false }).unwrap();
    s.sim().unwrap().update(|st| st.online = false);
    s.send(diag_core::session::Command::Connect(Protocol::Iso9141));
    std::thread::sleep(Duration::from_millis(400));
    let t = std::time::Instant::now();
    s.send(diag_core::session::Command::Disconnect);
    loop {
        match s.events().recv_timeout(Duration::from_secs(2)).expect("no state event") {
            diag_core::Event::State(diag_core::ConnState::Disconnected) => break,
            _ => continue,
        }
    }
    assert!(t.elapsed() < Duration::from_secs(1), "disconnect took {:?}", t.elapsed());
}

#[test]
fn hardware_serial_kline() {
    let _g = serial();
    let Ok(path) = std::env::var("DIAG_TEST_SERIAL") else { return };
    suite("serial", backend::open(&BackendConfig::SerialKLine { path, baud: 10_400 }).unwrap(), false);
}

#[test]
fn hardware_adapter() {
    let _g = serial();
    let Ok(path) = std::env::var("DIAG_TEST_ADAPTER") else { return };
    suite("adapter-hw", backend::open(&BackendConfig::Adapter { path, baud: 115_200 }).unwrap(), false);
}

#[test]
fn adapter_forwards_fault_codes() {
    let _g = serial();
    let (host, mut dev) = adapter::pipe();
    let stop = Arc::new(AtomicBool::new(false));
    let inner = backend::open(&BackendConfig::Virtual { echo: false }).unwrap();
    let sim = inner.sim().unwrap();
    sim.update(|s| s.dtcs = vec![Dtc::new("P0420", DtcStatus::Stored), Dtc::new("P0171", DtcStatus::Pending)]);
    let server = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut inner = inner;
            let _ = adapter::serve(inner.as_mut(), &mut dev, "fake-adapter", &stop);
        })
    };
    let mut b = AdapterBackend::new(host, "pipe");
    b.connect(Protocol::Iso9141).unwrap();
    assert!(b.capabilities().dtcs);
    let list = b.read_dtcs().unwrap();
    assert_eq!(list, vec![Dtc::new("P0420", DtcStatus::Stored), Dtc::new("P0171", DtcStatus::Pending)]);
    b.clear_dtcs().unwrap();
    assert!(b.read_dtcs().unwrap().is_empty());
    b.disconnect().unwrap();
    drop(b);
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
}

#[test]
fn overheating_sets_p0217() {
    let _g = serial();
    let mut b = backend::open(&BackendConfig::Virtual { echo: false }).unwrap();
    b.sim().unwrap().update(|s| {
        s.warmup = false;
        s.coolant_c = 121.0;
    });
    // Like a real ECU, the simulator stores the code as soon as it is hot, whoever asks:
    // libOBD2's init already sends requests (the supported PIDs).
    b.connect(Protocol::Iso9141).unwrap();
    let temp = b.request(Service::CoolantTemp).unwrap();
    assert_eq!(temp, diag_core::Value::Number { value: 121.0, unit: "°C" });
    assert_eq!(b.read_dtcs().unwrap(), vec![Dtc::new("P0217", DtcStatus::Stored)]);
}

#[test]
fn session_watch_reports_new_fault_codes() {
    use diag_core::session::Command;
    let _g = serial();
    let s = Session::start(&BackendConfig::Virtual { echo: false }).unwrap();
    let sim = s.sim().unwrap().clone();
    sim.update(|st| st.dtcs = vec![Dtc::new("P0300", DtcStatus::Stored)]);
    s.send(Command::WatchDtcs(Some(Duration::from_millis(200))));
    s.send(Command::Connect(Protocol::Iso9141));

    let next_dtcs = || loop {
        match s.events().recv_timeout(Duration::from_secs(10)).expect("no DTC event") {
            diag_core::Event::Dtcs { list, new, cleared, baseline, .. } => return (list, new, cleared, baseline),
            diag_core::Event::State(diag_core::ConnState::Failed(m)) => panic!("connect failed: {m}"),
            _ => continue,
        }
    };
    let (list, new, _, baseline) = next_dtcs();
    assert!(baseline);
    assert_eq!(list.len(), 1);
    assert!(new.is_empty(), "codes present at connect are not news");

    sim.update(|st| st.dtcs.push(Dtc::new("P0118", DtcStatus::Stored)));
    let (_, new, _, baseline) = loop {
        let r = next_dtcs();
        if !r.1.is_empty() {
            break r;
        }
    };
    assert!(!baseline);
    assert_eq!(new, vec![Dtc::new("P0118", DtcStatus::Stored)]);

    s.send(Command::ClearDtcs);
    let (list, _, cleared, _) = loop {
        let r = next_dtcs();
        if !r.2.is_empty() {
            break r;
        }
    };
    assert!(list.is_empty());
    assert_eq!(cleared.len(), 2);
}

#[test]
fn car_support_and_any_libobd2_service() {
    let _g = serial();
    let mut b = backend::open(&BackendConfig::Virtual { echo: false }).unwrap();
    assert!(b.car_support().is_none(), "nothing known before connecting");
    b.connect(Protocol::Iso9141).unwrap();

    let cs = b.car_support().expect("libOBD2 read the supported PIDs at init");
    assert_eq!(cs.get(0x01, 0x00), Some(true), "$01 answered");
    assert_eq!(cs.get(0x01, 0x05), Some(true), "coolant listed");
    assert_eq!(cs.get(0x01, 0x0C), Some(true), "rpm listed");
    assert_eq!(cs.get(0x03, 0x00), None, "$03 has no PIDs supported");

    assert_eq!(cs.get(0x01, 0x08), Some(true), "bank 2 trim listed");
    let trim = diag_core::obd::by_name("OBD_GET_SHORT_FUEL_TRIM_BANK2").unwrap();
    let sample = b.request(Service::Sid(trim.sid)).unwrap();
    assert!(matches!(sample, diag_core::Value::Number { value, .. } if value.abs() < 6.0), "{sample:?}");
    let rpm = diag_core::obd::by_name("OBD_GET_ENGINE_RPM").unwrap();
    let v = b.request(Service::Sid(rpm.sid)).unwrap();
    assert!(matches!(v, diag_core::Value::Number { unit: "rpm", .. }), "{v:?}");
    let pids = diag_core::obd::by_name("OBD_GET_PIDS_SUPPORTED_01_20").unwrap();
    let diag_core::Value::Text(list) = b.request(Service::Sid(pids.sid)).unwrap() else { panic!("bitmap is text") };
    assert!(list.contains("$05") && list.contains("$0C"), "{list}");
}
