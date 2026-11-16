//! easy diagnostics: Slint front end. All car I/O goes through a
//! `diag_core::Session`, so this file never knows which port is in use.

mod bus;
mod history;
mod snapshot;

use diag_core::backend::{BackendConfig, Protocol, Service, Value};
use diag_core::line::serial_kline::{list_ports, PortInfo};
use diag_core::line::virtual_duplex::Faults;
use diag_core::session::Command;
use diag_core::{ConnState, Event, Session};
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

slint::include_modules!();

const BUS_MAX: usize = 3000;
const LOG_MAX: usize = 400;
const EVENTS_PER_TICK: usize = 4000;
const LIVE_PERIODS_MS: [u64; 4] = [250, 500, 1000, 2000];
const ADAPTER_BAUD: u32 = 115_200;
const KLINE_BAUD: u32 = 10_400;
/// How often the port list is rescanned while a serial backend is picked (USB hotplug).
const PORT_SCAN_EVERY: Duration = Duration::from_millis(1500);

struct Controller {
    ui: slint::Weak<AppWindow>,
    session: Option<Session>,
    session_cfg: Option<BackendConfig>,
    ports: Vec<PortInfo>,
    last_port_scan: Instant,
    bus: Rc<VecModel<BusLine>>,
    log: Rc<VecModel<LogLine>>,
    assembler: bus::Assembler,
    /// Wall-clock instant of line time zero, learned from the first tapped byte.
    line_epoch: Option<Instant>,
    coolant: history::History,
    started: Instant,
    bus_frames: i32,
    bus_errors: i32,
    reading_info: usize,
}

impl Controller {
    fn new(ui: &AppWindow) -> Self {
        let bus = Rc::new(VecModel::default());
        let log = Rc::new(VecModel::default());
        let s = ui.global::<AppState>();
        s.set_bus(ModelRc::from(bus.clone()));
        s.set_log(ModelRc::from(log.clone()));
        let mut c = Controller {
            ui: ui.as_weak(),
            session: None,
            session_cfg: None,
            ports: Vec::new(),
            last_port_scan: Instant::now(),
            bus,
            log,
            assembler: bus::Assembler::default(),
            line_epoch: None,
            coolant: history::History::new(120.0),
            started: Instant::now(),
            bus_frames: 0,
            bus_errors: 0,
            reading_info: 0,
        };
        c.refresh_ports();
        c.info("Ready. Pick a connection and press Connect.");
        c
    }

    fn with_state(&self, f: impl FnOnce(&AppState)) {
        if let Some(ui) = self.ui.upgrade() {
            f(&ui.global::<AppState>());
        }
    }

    // ---- log -------------------------------------------------------------

    fn push_log(&self, level: i32, text: impl Into<String>) {
        let t = self.started.elapsed().as_secs();
        self.log.insert(
            0,
            LogLine { time: format!("{:02}:{:02}", t / 60, t % 60).into(), text: text.into().into(), level },
        );
        if self.log.row_count() > LOG_MAX {
            self.log.remove(LOG_MAX);
        }
    }
    fn info(&self, t: impl Into<String>) {
        self.push_log(0, t);
    }
    fn good(&self, t: impl Into<String>) {
        self.push_log(1, t);
    }
    fn warn(&self, t: impl Into<String>) {
        self.push_log(2, t);
    }
    fn error(&self, t: impl Into<String>) {
        self.push_log(3, t);
    }
    fn toast(&self, t: impl Into<String>) {
        let t: String = t.into();
        self.with_state(|s| s.set_toast(t.into()));
    }

    // ---- UI callbacks ------------------------------------------------------

    fn refresh_ports(&mut self) {
        self.last_port_scan = Instant::now();
        let ports = list_ports();
        let same = ports.len() == self.ports.len() && ports.iter().zip(&self.ports).all(|(a, b)| a == b);
        if same {
            return self.port_selected(); // permissions may have changed
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let s = ui.global::<AppState>();
        let selected = self.ports.get(s.get_port_index() as usize).map(|p| p.path.clone());
        let (added, removed): (Vec<_>, Vec<_>) = (
            ports.iter().filter(|p| !self.ports.iter().any(|o| o.path == p.path)).map(|p| p.label()).collect(),
            self.ports.iter().filter(|o| !ports.iter().any(|p| p.path == o.path)).map(|o| o.path.clone()).collect(),
        );
        let first_scan = self.ports.is_empty() && removed.is_empty();
        self.ports = ports;

        let labels: Vec<SharedString> = self.ports.iter().map(|p| p.label().into()).collect();
        s.set_ports(ModelRc::new(VecModel::from(labels)));
        // Keep the user's port when others come and go; otherwise prefer a K-line
        // cable for the cable backend and a CDC device for the adapter backend.
        let want_adapter = s.get_backend_index() == 2;
        let index = selected
            .and_then(|path| self.ports.iter().position(|p| p.path == path))
            .or_else(|| self.ports.iter().position(|p| p.looks_like_adapter() == want_adapter))
            .unwrap_or(0);
        s.set_port_index(index as i32);
        drop(s);
        if !first_scan {
            for l in added {
                self.info(format!("Port plugged in: {l}"));
            }
            for p in removed {
                self.warn(format!("Port removed: {p}"));
            }
        }
        self.port_selected();
    }

    /// Updates the hint under the port picker for the selected port.
    fn port_selected(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let s = ui.global::<AppState>();
        let backend = s.get_backend_index();
        let note = match self.ports.get(s.get_port_index() as usize) {
            None => "Plug in a USB K-line cable (FTDI, CH340, CP210x, PL2303) or a libOBD2 adapter.".to_string(),
            Some(p) => {
                let mut notes = p.notes();
                if backend == 1 && p.looks_like_adapter() {
                    notes.push("This looks like an MCU board; if it runs libOBD2, pick 'libOBD2 adapter'.".into());
                } else if backend == 2 && !p.looks_like_adapter() {
                    notes.push("This looks like a plain K-line cable; pick 'USB serial K-line' for it.".into());
                }
                if let Some(sn) = &p.serial_number {
                    notes.insert(0, format!("Serial number {sn}."));
                }
                notes.join(" ")
            }
        };
        s.set_port_note(note.into());
    }

    fn config_from_ui(&self) -> Result<(BackendConfig, Protocol), String> {
        let ui = self.ui.upgrade().ok_or("window closed")?;
        let s = ui.global::<AppState>();
        let protocol = Protocol::ALL[s.get_protocol_index().clamp(0, 1) as usize];
        let port = || {
            self.ports
                .get(s.get_port_index() as usize)
                .map(|p| p.path.clone())
                .ok_or_else(|| "No serial port selected".to_string())
        };
        let cfg = match s.get_backend_index() {
            0 => BackendConfig::Virtual { echo: s.get_echo() },
            1 => BackendConfig::SerialKLine { path: port()?, baud: KLINE_BAUD },
            _ => BackendConfig::Adapter { path: port()?, baud: ADAPTER_BAUD },
        };
        Ok((cfg, protocol))
    }

    fn connect(&mut self) {
        let (cfg, protocol) = match self.config_from_ui() {
            Ok(c) => c,
            Err(e) => return self.toast(e),
        };
        if self.session_cfg.as_ref() != Some(&cfg) {
            self.session = None; // stops the old worker
            match Session::start(&cfg) {
                Ok(s) => {
                    self.with_state(|st| {
                        st.set_backend_label(s.capabilities().backend.clone().into());
                        st.set_simulated(s.capabilities().simulated);
                    });
                    self.session = Some(s);
                    self.session_cfg = Some(cfg.clone());
                    self.line_epoch = None;
                    self.assembler = bus::Assembler::default();
                }
                Err(e) => return self.toast(format!("Could not open {}: {e}", cfg.label())),
            }
        }
        self.apply_sim();
        self.info(format!("Connecting with {protocol} via {}", cfg.label()));
        if let Some(s) = &self.session {
            s.send(Command::Connect(protocol));
        }
    }

    fn disconnect(&mut self) {
        if let Some(s) = &self.session {
            s.send(Command::Disconnect);
        }
    }

    fn read_info(&mut self) {
        if let Some(s) = &self.session {
            self.reading_info = 2;
            self.with_state(|st| st.set_reading_info(true));
            s.send(Command::Request(Service::Vin));
            s.send(Command::Request(Service::CalId));
        }
    }

    fn toggle_live(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let st = ui.global::<AppState>();
        let Some(s) = &self.session else { return };
        if st.get_live() {
            s.send(Command::StopLive);
        } else {
            let ms = LIVE_PERIODS_MS[st.get_live_period_index().clamp(0, 3) as usize];
            s.send(Command::StartLive { services: vec![Service::CoolantTemp], period: Duration::from_millis(ms) });
        }
    }

    fn apply_sim(&self) {
        let (Some(ui), Some(s)) = (self.ui.upgrade(), &self.session) else { return };
        let Some(sim) = s.sim() else { return };
        let st = ui.global::<AppState>();
        sim.update(|v| {
            v.coolant_c = st.get_sim_coolant() as f64;
            v.warmup = st.get_sim_warmup();
            v.online = st.get_sim_online();
        });
        sim.set_faults(Faults {
            corrupt_pct: st.get_fault_corrupt(),
            drop_pct: st.get_fault_drop(),
            parity_pct: st.get_fault_parity(),
        });
    }

    fn clear_bus(&mut self) {
        self.bus.set_vec(Vec::new());
        self.bus_frames = 0;
        self.bus_errors = 0;
        self.with_state(|s| {
            s.set_bus_frames(0);
            s.set_bus_errors(0);
        });
    }

    fn clear_history(&mut self) {
        self.coolant.clear();
        self.with_state(|s| {
            s.set_spark_line("".into());
            s.set_spark_area("".into());
            s.set_spark_span("".into());
            s.set_coolant_min("--".into());
            s.set_coolant_max("--".into());
            s.set_coolant_avg("--".into());
            s.set_coolant_rate("--".into());
        });
    }

    // ---- session events ------------------------------------------------------

    fn tick(&mut self) {
        if self.last_port_scan.elapsed() >= PORT_SCAN_EVERY {
            let rescan = self.ui.upgrade().is_some_and(|ui| {
                let s = ui.global::<AppState>();
                s.get_backend_index() != 0 && !s.get_connected() && !s.get_busy()
            });
            if rescan {
                self.refresh_ports();
            } else {
                self.last_port_scan = Instant::now();
            }
        }
        let events: Vec<Event> = match &self.session {
            Some(s) => s.events().try_iter().take(EVENTS_PER_TICK).collect(),
            None => return,
        };
        let had_events = !events.is_empty();
        for ev in events {
            self.handle(ev);
        }
        if let Some(epoch) = self.line_epoch {
            if let Some(f) = self.assembler.flush_if_idle(epoch.elapsed()) {
                self.add_frame(f);
            }
        }
        if had_events {
            self.with_state(|s| {
                s.set_bus_frames(self.bus_frames);
                s.set_bus_errors(self.bus_errors);
            });
        }
    }

    fn handle(&mut self, ev: Event) {
        match ev {
            Event::State(state) => self.on_state(state),
            Event::Value { service, value, at } => self.on_value(service, value, at),
            Event::Error { context, error } => {
                let live = context == Service::CoolantTemp.label();
                if context == Service::Vin.label() || context == Service::CalId.label() {
                    self.info_done();
                    self.toast(format!("{context}: {error}"));
                }
                if live {
                    self.warn(format!("{context}: {error}"));
                } else {
                    self.error(format!("{context}: {error}"));
                }
            }
            Event::Frame(tap) => {
                if self.line_epoch.is_none() {
                    self.line_epoch = Some(Instant::now() - tap.at);
                }
                if self.bus_paused() {
                    return;
                }
                for f in self.assembler.push(tap) {
                    self.add_frame(f);
                }
            }
            Event::Live(on) => {
                self.with_state(|s| s.set_live(on));
                if on {
                    self.info("Live polling started");
                } else {
                    self.info("Live polling stopped");
                }
            }
            Event::Ds2Response { request, response } => {
                self.info(format!("DS2 {} → {}", bus::hex(&request), bus::hex(&response)));
            }
        }
    }

    fn bus_paused(&self) -> bool {
        self.ui.upgrade().is_some_and(|ui| ui.global::<AppState>().get_bus_paused())
    }

    fn info_done(&mut self) {
        self.reading_info = self.reading_info.saturating_sub(1);
        if self.reading_info == 0 {
            self.with_state(|s| s.set_reading_info(false));
        }
    }

    fn on_state(&mut self, state: ConnState) {
        match state {
            ConnState::Connecting(p) => {
                self.with_state(|s| {
                    s.set_state("connecting".into());
                    s.set_state_detail(match p {
                        Protocol::Iso9141 => "Waking up the ECU: 5-baud init at address 0x33…".into(),
                        Protocol::Ds2 => "Probing the DS2 ECU…".into(),
                    });
                });
            }
            ConnState::Connected(info) => {
                self.good(format!("Connected · {} · {}", info.protocol, info.detail));
                self.with_state(|s| {
                    s.set_state("connected".into());
                    s.set_state_detail(format!("{} · {}", info.protocol, info.detail).into());
                    s.set_toast("".into());
                });
                self.read_info();
            }
            ConnState::Disconnected => {
                self.info("Disconnected");
                self.reading_info = 0;
                self.with_state(|s| {
                    s.set_state("disconnected".into());
                    s.set_state_detail("".into());
                    s.set_live(false);
                    s.set_reading_info(false);
                    s.set_coolant_valid(false);
                });
            }
            ConnState::Failed(msg) => {
                self.error(format!("Connection failed: {msg}"));
                self.toast(format!("Connection failed: {msg}"));
                self.with_state(|s| {
                    s.set_state("failed".into());
                    s.set_state_detail(msg.into());
                    s.set_live(false);
                });
            }
        }
    }

    fn on_value(&mut self, service: Service, value: Value, at: Duration) {
        match (service, &value) {
            (Service::Vin, Value::Text(t)) => {
                self.info_done();
                self.good(format!("VIN {t}"));
                self.with_state(|s| s.set_vin(t.into()));
            }
            (Service::CalId, Value::Text(t)) => {
                self.info_done();
                self.good(format!("Calibration ID {t}"));
                self.with_state(|s| s.set_calid(t.into()));
            }
            (Service::CoolantTemp, Value::Number { value, .. }) => {
                let t = at.as_secs_f64();
                self.coolant.push(t, *value);
                let stats = self.coolant.stats();
                let (line, area) = self.coolant.paths(t);
                let span = self.coolant.span(t);
                self.with_state(|s| {
                    s.set_coolant(*value as f32);
                    s.set_coolant_valid(true);
                    s.set_spark_line(line.into());
                    s.set_spark_area(area.into());
                    s.set_spark_span(if span >= 60.0 { format!("−{:.0} min", span / 60.0) } else { format!("−{span:.0} s") }.into());
                    if let Some(st) = stats {
                        s.set_coolant_min(format!("{:.0}°", st.min).into());
                        s.set_coolant_max(format!("{:.0}°", st.max).into());
                        s.set_coolant_avg(format!("{:.1}°", st.avg).into());
                        s.set_coolant_rate(
                            st.rate_per_min.map(|r| format!("{r:+.1} °C/min")).unwrap_or("--".into()).into(),
                        );
                    }
                });
            }
            _ => self.info(format!("{service}: {value}")),
        }
    }

    fn add_frame(&mut self, f: bus::Frame) {
        use diag_core::line::Dir;
        let (note, ok) = bus::explain(&f);
        self.bus_frames += 1;
        if !ok {
            self.bus_errors += 1;
        }
        let line = BusLine {
            time: format!("{:9.3}", f.at.as_secs_f64()).into(),
            dir: match f.dir {
                Dir::Tx => "TX",
                Dir::Rx => "RX",
                Dir::Pulse => "5BD",
            }
            .into(),
            hex: bus::hex(&f.bytes).into(),
            note: note.into(),
            ok,
        };
        self.bus.insert(0, line);
        if self.bus.row_count() > BUS_MAX {
            self.bus.remove(BUS_MAX);
        }
    }
}

fn main() -> Result<(), slint::PlatformError> {
    let ui = AppWindow::new()?;
    let ctl = Rc::new(RefCell::new(Controller::new(&ui)));
    let s = ui.global::<AppState>();

    macro_rules! on {
        ($setter:ident, $method:ident) => {{
            let ctl = ctl.clone();
            s.$setter(move || ctl.borrow_mut().$method());
        }};
    }
    on!(on_connect, connect);
    on!(on_disconnect, disconnect);
    on!(on_refresh_ports, refresh_ports);
    on!(on_port_selected, port_selected);
    on!(on_read_info, read_info);
    on!(on_toggle_live, toggle_live);
    on!(on_clear_bus, clear_bus);
    on!(on_clear_history, clear_history);
    on!(on_sim_changed, apply_sim);
    {
        let weak = ui.as_weak();
        s.on_dismiss_toast(move || {
            if let Some(ui) = weak.upgrade() {
                ui.global::<AppState>().set_toast("".into());
            }
        });
    }

    let timer = Timer::default();
    {
        let ctl = ctl.clone();
        timer.start(TimerMode::Repeated, Duration::from_millis(33), move || ctl.borrow_mut().tick());
    }

    // Dev aid: EASYDIAG_SNAPSHOT_DIR=dir runs a scripted tour against the
    // virtual ECU, saves one PNG per page and quits.
    let _tour = std::env::var_os("EASYDIAG_SNAPSHOT_DIR").map(|dir| snapshot::start_tour(&ui, dir.into()));

    ui.run()?;
    drop(timer);
    ctl.borrow_mut().session = None; // disconnect and join the worker before exit
    Ok(())
}
