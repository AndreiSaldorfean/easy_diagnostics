//! easy diagnostics: Slint front end. All car I/O goes through a
//! `diag_core::Session`, so this file never knows which port is in use.

mod bus;
mod catalog;
mod dashboard;
mod guide;
mod history;
mod notify;
mod settings;
mod snapshot;

use diag_core::backend::{BackendConfig, Capabilities, Protocol, Service, Value};
use diag_core::line::serial_kline::{list_ports, PortInfo};
use diag_core::line::virtual_duplex::Faults;
use diag_core::session::Command;
use diag_core::sim::SIM_DTC_PRESETS;
use diag_core::{ConnState, DiagError, Dtc, DtcStatus, Event, Session};
use notify::{clock, Level, Notices};
use settings::Settings;
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

slint::include_modules!();

const LOG_MAX: usize = 400;
const CONSOLE_MAX: usize = 200;
const EVENTS_PER_TICK: usize = 4000;
const LIVE_PERIODS_MS: [u64; 4] = [250, 500, 1000, 2000];
const ADAPTER_BAUD: u32 = 115_200;
const KLINE_BAUD: u32 = 10_400;
/// How often the port list is rescanned while a serial backend is picked (USB hotplug).
const PORT_SCAN_EVERY: Duration = Duration::from_millis(1500);
/// Console entry for reading the fault memory, after the `Service`s.
const CONSOLE_DTCS: &str = "Fault codes ($03 / $07)";

fn workspace_from(i: i32) -> Workspace {
    match i {
        0 => Workspace::Gauges,
        2 => Workspace::Advanced,
        _ => Workspace::Normal,
    }
}

fn workspace_index(w: Workspace) -> i32 {
    match w {
        Workspace::Gauges => 0,
        Workspace::Normal => 1,
        Workspace::Advanced => 2,
    }
}

/// The OBD2 request bytes behind a service, for the console.
fn obd_request(s: Service) -> &'static str {
    match s {
        Service::Vin => "$09 $02",
        Service::CalId => "$09 $04",
        Service::CoolantTemp => "$01 $05",
        Service::Sid(_) => "libOBD2",
    }
}

/// What the guide knows about one entry on this connection.
#[derive(Default)]
struct GuideRuntime {
    /// Last value read, as shown.
    value: String,
    value_at: String,
    /// The last read failed, with why.
    failed: Option<String>,
    /// A read is in progress.
    pending: bool,
    /// The ECU refused one of the entry's requests on this connection.
    refused: bool,
}

/// Where a guide card stands on this connection.
struct GuideStatus {
    /// libOBD2 has a service or request function for it.
    lib: bool,
    /// The car lists it in its "PIDs supported" answers; `None` when unknown.
    car: Option<bool>,
    /// The Read button works through this backend.
    readable: bool,
    /// Lib and car both: the parameter can be used.
    supported: bool,
    note: String,
}

impl GuideStatus {
    /// Read and Graph may be pressed: the backend can request it and the car does not refuse it.
    fn can_use(&self) -> bool {
        self.readable && self.car != Some(false)
    }
}

/// What the console is waiting for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum ConsoleReq {
    Service(Service),
    Dtcs,
}

struct Controller {
    dashboard: dashboard::Dashboard,
    ui: slint::Weak<AppWindow>,
    settings: Settings,
    session: Option<Session>,
    session_cfg: Option<BackendConfig>,
    caps: Option<Capabilities>,
    connected: bool,
    ports: Vec<PortInfo>,
    last_port_scan: Instant,
    bus: Rc<VecModel<BusLine>>,
    log: Rc<VecModel<LogLine>>,
    notices: Notices,
    assembler: bus::Assembler,
    /// Wall-clock instant of line time zero, learned from the first tapped byte.
    line_epoch: Option<Instant>,
    coolant: history::History,
    /// Arrival times of live values, for the poll rate.
    live_arrivals: VecDeque<Instant>,
    started: Instant,
    bus_frames: i32,
    bus_errors: i32,
    reading_info: usize,
    // Fault memory
    dtcs: Rc<VecModel<DtcRow>>,
    dtc_first_seen: BTreeMap<String, String>,
    dtc_new: BTreeSet<String>,
    dtc_unavailable_noted: bool,
    // Console
    console: Rc<VecModel<ConsoleLine>>,
    console_pending: VecDeque<(ConsoleReq, Instant)>,
    sim_dtcs_text: String,
    // Live polling: the Live page and the guide's graph share the session's poll loop.
    live_page: bool,
    // Services guide
    guide: Rc<VecModel<GuideEntry>>,
    guide_maps: Vec<Option<Image>>,
    guide_rt: Vec<GuideRuntime>,
    /// What the car listed in its "PIDs supported" answers, from the last connect.
    car_support: Option<diag_core::CarSupport>,
    /// Labels of the collapsed SID groups.
    guide_collapsed: BTreeSet<String>,
    /// The entry being graphed, and its history.
    graph: Option<usize>,
    graph_hist: history::History,
}

impl Controller {
    fn new(ui: &AppWindow) -> Self {
        let bus = Rc::new(VecModel::default());
        let log = Rc::new(VecModel::default());
        let dtcs = Rc::new(VecModel::default());
        let console = Rc::new(VecModel::default());
        let guide = Rc::new(VecModel::default());
        let notices = Notices::new();
        let settings = Settings::load();
        let s = ui.global::<AppState>();
        s.set_bus(ModelRc::from(bus.clone()));
        s.set_log(ModelRc::from(log.clone()));
        s.set_dtcs(ModelRc::from(dtcs.clone()));
        s.set_console(ModelRc::from(console.clone()));
        s.set_guide(ModelRc::from(guide.clone()));
        s.set_notices(notices.all_model());
        s.set_popups(notices.popups_model());
        s.set_settings_path(Settings::path().display().to_string().into());
        let mut services: Vec<SharedString> = Service::ALL.iter().map(|s| s.label().into()).collect();
        services.push(CONSOLE_DTCS.into());
        s.set_console_services(ModelRc::new(VecModel::from(services)));
        let presets: Vec<SharedString> = SIM_DTC_PRESETS.iter().map(|c| (*c).into()).collect();
        s.set_sim_dtc_presets(ModelRc::new(VecModel::from(presets)));

        // Restore the workspace and connection choices.
        let ws = workspace_from(settings.initial_workspace());
        s.set_workspace(ws);
        s.set_page(if ws == Workspace::Gauges { 6 } else { 0 });
        s.set_backend_index(settings.backend_index);
        s.set_live_period_index(settings.live_period_index);
        drop(s);

        let mut c = Controller {
            dashboard: dashboard::Dashboard::new(),
            ui: ui.as_weak(),
            settings,
            session: None,
            session_cfg: None,
            caps: None,
            connected: false,
            ports: Vec::new(),
            last_port_scan: Instant::now(),
            bus,
            log,
            notices,
            assembler: bus::Assembler::default(),
            line_epoch: None,
            coolant: history::History::new(120.0),
            live_arrivals: VecDeque::new(),
            started: Instant::now(),
            bus_frames: 0,
            bus_errors: 0,
            reading_info: 0,
            dtcs,
            dtc_first_seen: BTreeMap::new(),
            dtc_new: BTreeSet::new(),
            dtc_unavailable_noted: false,
            console,
            console_pending: VecDeque::new(),
            sim_dtcs_text: String::new(),
            live_page: false,
            guide,
            guide_maps: Controller::guide_maps(),
            guide_rt: guide::entries().iter().map(|_| GuideRuntime::default()).collect(),
            guide_collapsed: guide::entries().iter().map(|e| e.group.clone()).collect(),
            car_support: None,
            graph: None,
            graph_hist: history::History::new(120.0),
        };
        c.show_garage();
        c.render_dashboard();
        c.settings_to_ui();
        c.set_dtc_state();
        c.build_modes();
        c.build_guide();
        c.refresh_ports();
        c.info("Ready. Pick a connection and press Connect.");
        c
    }

    fn with_state(&self, f: impl FnOnce(&AppState)) {
        if let Some(ui) = self.ui.upgrade() {
            f(&ui.global::<AppState>());
        }
    }

    // ---- log & notifications -------------------------------------------------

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

    /// Bell + (if enabled) pop-up.
    fn notify(&mut self, level: Level, title: &str, body: &str) {
        let popup = self.settings.popups;
        self.notify_with(level, title, body, popup);
    }

    fn notify_with(&mut self, level: Level, title: &str, body: &str, popup: bool) {
        let open = self.ui.upgrade().is_some_and(|ui| ui.global::<AppState>().get_notices_open());
        self.notices.push(level, title, body, &clock(), popup && !open);
        if open {
            self.notices.mark_all_read();
        }
        let unread = self.notices.unread();
        self.with_state(|s| s.set_unread(unread));
    }

    fn toggle_notices(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let s = ui.global::<AppState>();
        let open = !s.get_notices_open();
        s.set_notices_open(open);
        if open {
            self.notices.mark_all_read();
            s.set_unread(0);
        }
    }

    fn dismiss_popup(&mut self, id: i32) {
        self.notices.dismiss(id);
    }

    fn clear_notices(&mut self) {
        self.notices.clear();
        self.with_state(|s| s.set_unread(0));
    }

    fn clear_log(&mut self) {
        self.log.set_vec(Vec::new());
    }

    // ---- settings ------------------------------------------------------------

    fn settings_to_ui(&self) {
        let st = &self.settings;
        self.with_state(|s| {
            s.set_set_startup_workspace(st.startup_workspace);
            s.set_set_auto_info(st.auto_info);
            s.set_set_gauges_autolive(st.gauges_autolive);
            s.set_set_dtc_watch(st.dtc_watch);
            s.set_set_dtc_period_index(st.dtc_period_index);
            s.set_set_popups(st.popups);
            s.set_set_notify_cleared(st.notify_cleared);
            s.set_set_bus_max_index(st.bus_max_index);
        });
    }

    fn settings_from_ui(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let s = ui.global::<AppState>();
        let st = &mut self.settings;
        st.startup_workspace = s.get_set_startup_workspace();
        st.auto_info = s.get_set_auto_info();
        st.gauges_autolive = s.get_set_gauges_autolive();
        st.dtc_watch = s.get_set_dtc_watch();
        st.dtc_period_index = s.get_set_dtc_period_index();
        st.popups = s.get_set_popups();
        st.notify_cleared = s.get_set_notify_cleared();
        st.bus_max_index = s.get_set_bus_max_index();
        st.last_workspace = workspace_index(s.get_workspace());
        st.backend_index = s.get_backend_index();
        st.live_period_index = s.get_live_period_index();
    }

    fn save_settings(&mut self) {
        self.settings_from_ui();
        if let Err(e) = self.settings.save() {
            self.warn(format!("Could not save settings to {}: {e}", Settings::path().display()));
        }
    }

    fn settings_changed(&mut self) {
        let watch_before = self.settings.dtc_period();
        self.save_settings();
        if self.settings.dtc_period() != watch_before {
            self.apply_dtc_watch();
        }
        let max = self.settings.bus_max();
        while self.bus.row_count() > max {
            self.bus.remove(self.bus.row_count() - 1);
        }
    }

    fn reset_settings(&mut self) {
        let keep_ws = self.settings.last_workspace;
        self.settings = Settings { last_workspace: keep_ws, ..Settings::default() };
        self.settings_to_ui();
        self.settings_changed();
        self.info("Settings reset to defaults");
    }

    /// Tells the session how often to check the fault memory.
    fn apply_dtc_watch(&mut self) {
        if let Some(s) = &self.session {
            s.send(Command::WatchDtcs(self.settings.dtc_period()));
        }
        self.set_dtc_state();
    }

    fn workspace_changed(&mut self) {
        self.save_settings();
        let gauges = self.ui.upgrade().is_some_and(|ui| ui.global::<AppState>().get_workspace() == Workspace::Gauges);
        if gauges {
            self.maybe_autolive();
        }
    }

    /// In Gauges, live data starts by itself once connected.
    fn maybe_autolive(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let s = ui.global::<AppState>();
        if self.connected && self.settings.gauges_autolive && s.get_workspace() == Workspace::Gauges && !s.get_live() {
            drop(s);
            self.toggle_live();
        }
    }

    // ---- window ----------------------------------------------------------------

    fn toggle_fullscreen(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let fs = !ui.global::<AppState>().get_fullscreen();
        ui.window().set_fullscreen(fs);
        ui.global::<AppState>().set_fullscreen(fs);
    }

    fn toggle_maximize(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let max = !ui.window().is_maximized();
        ui.window().set_maximized(max);
        ui.global::<AppState>().set_maximized(max);
    }

    /// The window has no system frame; the title bar moves it.
    fn drag_window(&mut self) {
        use slint::winit_030::WinitWindowAccessor;
        if let Some(ui) = self.ui.upgrade() {
            ui.window().with_winit_window(|w| {
                let _ = w.drag_window();
            });
        }
    }

    /// Resizing from the window edges: 0 n, 1 ne, 2 e, 3 se, 4 s, 5 sw, 6 w, 7 nw.
    fn resize_window(&mut self, edge: i32) {
        use slint::winit_030::{winit::window::ResizeDirection as D, WinitWindowAccessor};
        let dir = [D::North, D::NorthEast, D::East, D::SouthEast, D::South, D::SouthWest, D::West, D::NorthWest];
        let Some(&dir) = dir.get(edge as usize) else { return };
        if let Some(ui) = self.ui.upgrade() {
            ui.window().with_winit_window(|w| {
                let _ = w.drag_resize_window(dir);
            });
        }
    }

    /// Keeps the maximize button right when the window manager maximizes or
    /// restores the window itself (keyboard shortcut, screen edge snap).
    fn sync_window_state(&self) {
        if let Some(ui) = self.ui.upgrade() {
            let s = ui.global::<AppState>();
            let max = ui.window().is_maximized();
            if s.get_maximized() != max {
                s.set_maximized(max);
            }
        }
    }

    fn minimize(&mut self) {
        if let Some(ui) = self.ui.upgrade() {
            ui.window().set_minimized(true);
        }
    }

    fn quit(&mut self) {
        let _ = slint::quit_event_loop();
    }

    // ---- connection -------------------------------------------------------------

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
                self.notify_with(Level::Info, "Port plugged in", &l, false);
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
                .ok_or_else(|| "No serial port selected. Plug in a cable or pick the virtual K-line.".to_string())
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
            Err(e) => return self.notify(Level::Error, "Can't connect", &e),
        };
        self.save_settings();
        if self.session_cfg.as_ref() != Some(&cfg) {
            self.session = None; // stops the old worker
            match Session::start(&cfg) {
                Ok(s) => {
                    let caps = s.capabilities().clone();
                    self.with_state(|st| {
                        st.set_backend_label(caps.backend.clone().into());
                        st.set_simulated(caps.simulated);
                    });
                    self.caps = Some(caps);
                    self.session = Some(s);
                    self.session_cfg = Some(cfg.clone());
                    self.line_epoch = None;
                    self.assembler = bus::Assembler::default();
                    self.apply_dtc_watch();
                    self.build_modes();
                    self.build_guide();
                }
                Err(e) => return self.notify(Level::Error, "Can't connect", &format!("Could not open {}: {e}", cfg.label())),
            }
        }
        self.apply_sim();
        self.reset_car();
        self.with_state(|s| s.set_state("connecting".into()));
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
        if self.session.is_none() {
            return;
        }
        self.live_page = !self.live_page;
        self.apply_polling();
    }

    /// Merge the visible readings into a single session poll list.
    fn apply_polling(&mut self) {
        let mut services = self.dashboard_services();
        if self.live_page && !services.contains(&Service::CoolantTemp) {
            services.push(Service::CoolantTemp);
        }
        if let Some(s) = self.graph.and_then(|i| guide::entries()[i].service()) {
            if !services.contains(&s) {
                services.push(s);
            }
        }
        let live_page = self.live_page;
        let ms = self
            .ui
            .upgrade()
            .map(|ui| LIVE_PERIODS_MS[ui.global::<AppState>().get_live_period_index().clamp(0, 3) as usize])
            .unwrap_or(500);
        self.with_state(|st| st.set_live(live_page));
        let Some(s) = &self.session else { return };
        if services.is_empty() {
            s.send(Command::StopLive);
        } else {
            s.send(Command::StartLive { services, period: Duration::from_millis(ms) });
        }
    }

    /// Polling ended under us (disconnect, lost connection): nothing is live any more.
    fn polling_stopped(&mut self) {
        self.live_page = false;
        self.with_state(|st| st.set_live(false));
        if self.graph.take().is_some() {
            self.refresh_guide();
        }
    }

    // ---- fault codes -------------------------------------------------------------

    fn read_dtcs(&mut self) {
        if let Some(s) = &self.session {
            self.with_state(|st| st.set_dtc_reading(true));
            s.send(Command::ReadDtcs);
        }
    }

    fn clear_dtcs(&mut self) {
        if let Some(s) = &self.session {
            self.with_state(|st| st.set_dtc_reading(true));
            self.info("Clearing the fault memory");
            s.send(Command::ClearDtcs);
        }
    }

    /// Pill and detail line of the fault-memory watch.
    fn set_dtc_state(&self) {
        let supported = self.caps.as_ref().is_some_and(|c| c.dtcs);
        let (state, detail) = if !self.connected {
            ("offline", "The fault memory is read when you connect.".to_string())
        } else if self.dtc_unavailable_noted || !supported {
            ("unavailable", diag_core::backend::NO_DTC_SUPPORT.to_string())
        } else if let Some(p) = self.settings.dtc_period() {
            let sim = if self.caps.as_ref().is_some_and(|c| c.simulated) { " (simulated ECU)" } else { "" };
            ("watching", format!("Read at connect, then checked every {} s for new codes{sim}.", p.as_secs()))
        } else {
            ("off", "The watch is off (Settings). Use Read now to check by hand.".to_string())
        };
        self.with_state(|s| {
            s.set_dtc_state(state.into());
            s.set_dtc_detail(detail.into());
            s.set_dtc_supported(supported && !self.dtc_unavailable_noted);
        });
    }

    fn on_dtcs(&mut self, list: Vec<Dtc>, new: Vec<Dtc>, cleared: Vec<Dtc>, baseline: bool) {
        self.guide_dtcs(&list);
        let now = clock();
        for d in &list {
            self.dtc_first_seen.entry(d.code.clone()).or_insert_with(|| now.clone());
        }
        let present: BTreeSet<&String> = list.iter().map(|d| &d.code).collect();
        self.dtc_first_seen.retain(|c, _| present.contains(c));
        self.dtc_new.retain(|c| present.contains(c));
        for d in &new {
            self.dtc_new.insert(d.code.clone());
        }

        // Stored first, then pending, then permanent; newest news on top.
        let mut sorted = list.clone();
        sorted.sort_by_key(|d| (!self.dtc_new.contains(&d.code), d.status, d.code.clone()));
        let rows: Vec<DtcRow> = sorted
            .iter()
            .map(|d| DtcRow {
                code: d.code.clone().into(),
                description: d.description().into(),
                system: d.system().into(),
                status: d.status.label().into(),
                first_seen: self.dtc_first_seen.get(&d.code).cloned().unwrap_or_default().into(),
                is_new: self.dtc_new.contains(&d.code),
            })
            .collect();
        self.dtcs.set_vec(rows);
        self.render_dashboard();
        self.with_state(|s| {
            s.set_dtc_reading(false);
            s.set_dtc_last_check(now.clone().into());
        });

        let codes = |v: &[Dtc]| v.iter().map(|d| d.code.as_str()).collect::<Vec<_>>().join(", ");
        if baseline {
            if list.is_empty() {
                self.good("Fault memory read: no codes stored");
            } else {
                self.warn(format!("Fault memory read: {} code(s) stored: {}", list.len(), codes(&list)));
                let title = format!("{} fault code{} in memory", list.len(), if list.len() == 1 { "" } else { "s" });
                let body = list.iter().take(3).map(|d| d.to_string()).collect::<Vec<_>>().join("\n");
                self.notify(Level::Warn, &title, &body);
            }
        }
        for d in &new {
            let what = match d.status {
                DtcStatus::Pending => "New pending fault code",
                DtcStatus::Permanent => "New permanent fault code",
                DtcStatus::Stored => "New fault code",
            };
            self.error(format!("{what} {d}"));
            self.notify(Level::Error, &format!("{what} {}", d.code), d.description());
        }
        if !cleared.is_empty() {
            self.info(format!("Fault code(s) gone: {}", codes(&cleared)));
            if self.settings.notify_cleared {
                self.notify(Level::Good, &format!("Cleared: {}", codes(&cleared)), "No longer in the ECU's fault memory.");
            }
        }
        self.console_answer(ConsoleReq::Dtcs, true, if list.is_empty() { "no codes".into() } else { codes(&list) });
    }

    // ---- console -------------------------------------------------------------------

    fn console_send(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let i = ui.global::<AppState>().get_console_service_index().max(0) as usize;
        let req = Service::ALL.get(i).map(|s| ConsoleReq::Service(*s)).unwrap_or(ConsoleReq::Dtcs);
        let Some(s) = &self.session else { return };
        match req {
            ConsoleReq::Service(svc) => s.send(Command::Request(svc)),
            ConsoleReq::Dtcs => s.send(Command::ReadDtcs),
        }
        self.console_pending.push_back((req, Instant::now()));
    }

    /// Records the answer to the oldest console request of this kind, if any.
    fn console_answer(&mut self, req: ConsoleReq, ok: bool, response: String) {
        let Some(pos) = self.console_pending.iter().position(|(r, _)| *r == req) else { return };
        let (_, sent) = self.console_pending.remove(pos).unwrap();
        let request = match req {
            ConsoleReq::Service(s) => format!("{} {}", obd_request(s), s.label()),
            ConsoleReq::Dtcs => CONSOLE_DTCS.to_string(),
        };
        self.console.insert(
            0,
            ConsoleLine {
                time: clock().into(),
                request: request.into(),
                response: response.into(),
                ms: format!("{} ms", sent.elapsed().as_millis()).into(),
                ok,
            },
        );
        if self.console.row_count() > CONSOLE_MAX {
            self.console.remove(CONSOLE_MAX);
        }
    }

    fn console_clear(&mut self) {
        self.console.set_vec(Vec::new());
    }

    /// The "Diagnostic modes" table for the current backend.
    fn build_modes(&self) {
        let caps = self.caps.as_ref();
        let has = |s: Service| caps.is_some_and(|c| c.services.contains(&s));
        let dtc = match caps {
            Some(c) if c.dtcs && c.simulated => 1,
            Some(c) if c.dtcs => 2,
            _ => 0,
        };
        let rows = [
            ("$01", "Current data", "Live values. libOBD2 decodes PID $05 (coolant temperature) so far.", if has(Service::CoolantTemp) { 2 } else { 0 }),
            ("$02", "Freeze frame", "Values captured when a fault code was stored.", 0),
            ("$03", "Stored fault codes", "Read once at connect, then watched for new codes.", dtc),
            ("$04", "Clear fault codes", "Clears codes and resets the monitors.", dtc),
            ("$05", "O2 sensor monitoring", "Oxygen sensor test results.", 0),
            ("$06", "On-board monitoring", "Results of non-continuous monitors.", 0),
            ("$07", "Pending fault codes", "Faults seen in the current or last drive cycle.", dtc),
            ("$08", "Control of on-board systems", "Run component tests.", 0),
            ("$09", "Vehicle information", "VIN and calibration ID.", if has(Service::Vin) { 2 } else { 0 }),
            ("$0A", "Permanent fault codes", "Codes a scan tool cannot clear.", 0),
            ("DS2", "BMW DS2", "Ident, fault memory and raw requests per ECU. Next on the roadmap.", 0),
        ];
        let rows: Vec<ModeRow> = rows
            .iter()
            .map(|(m, n, d, s)| ModeRow { mode: (*m).into(), name: (*n).into(), detail: (*d).into(), support: *s })
            .collect();
        self.with_state(|s| s.set_modes(ModelRc::new(VecModel::from(rows))));
    }

    // ---- services guide -------------------------------------------------------------

    /// Decodes every location map once; cards that share a map share the image.
    fn guide_maps() -> Vec<Option<Image>> {
        let mut decoded: BTreeMap<&str, Image> = BTreeMap::new();
        guide::entries()
            .iter()
            .map(|e| {
                let png = guide::map_png(&e.map)?;
                Some(decoded.entry(e.map.as_str()).or_insert_with(|| guide::image(png)).clone())
            })
            .collect()
    }

    /// Lib, car and Read status of card `i`, and a line saying why.
    fn guide_status(&self, i: usize) -> GuideStatus {
        let e = &guide::entries()[i];
        let rt = &self.guide_rt[i];
        let lib = e.in_lib();
        let car = if rt.refused {
            Some(false)
        } else {
            match e.probe() {
                guide::Probe::Pid(sid, pid) => self.car_support.as_ref().and_then(|c| c.get(sid, pid)),
                guide::Probe::AnyOf(sid, lo, hi) => {
                    self.car_support.as_ref().and_then(|c| c.get(sid, 0)).map(|_| {
                        (lo..=hi).any(|p| self.car_support.as_ref().and_then(|c| c.get(sid, p)) == Some(true))
                    })
                }
                // No "PIDs supported" to check: libOBD2 treats these services as supported.
                guide::Probe::None => self.car_support.as_ref().map(|_| true),
            }
        };
        // Before the first connect there is no backend yet: assume in-process libOBD2.
        let readable = match e.action() {
            guide::Read::Service(s) => self
                .caps
                .as_ref()
                .is_none_or(|c| c.services.contains(&s) || (matches!(s, Service::Sid(_)) && c.all_services)),
            guide::Read::Dtcs(_) => self.caps.as_ref().is_none_or(|c| c.dtcs),
            guide::Read::None | guide::Read::ClearDtcs => false,
        };
        let supported = lib && car == Some(true);

        let lib_note = if lib { format!("libOBD2: {}.", e.api) } else { "libOBD2 has no service for it yet.".to_string() };
        let car_note = match (car, rt.refused) {
            (_, true) => "The car refused it on this connection.".to_string(),
            (Some(true), _) => "The car lists it.".to_string(),
            (Some(false), _) => match e.probe() {
                guide::Probe::Pid(sid, pid) if pid != 0 => {
                    format!("The car does not list it (SID ${sid:02X} PIDs supported ${:02X}).", (pid - 1) & 0xE0)
                }
                _ => "The car does not answer this service.".to_string(),
            },
            (None, _) if self.connected => "This backend cannot tell what the car supports.".to_string(),
            (None, _) => "Connect to see whether the car has it.".to_string(),
        };
        let read_note = match e.action() {
            guide::Read::ClearDtcs => " Clear the codes from the Fault codes page.",
            _ if supported && readable && self.connected => " Press Read for the current value.",
            _ if lib && !readable && e.action() != guide::Read::None => " This backend cannot request it yet.",
            _ if lib && e.action() == guide::Read::None => " Read from here comes later (test results need a test ID).",
            _ => "",
        };
        GuideStatus { lib, car, readable, supported, note: format!("{lib_note} {car_note}{read_note}") }
    }

    fn guide_row(&self, i: usize) -> GuideEntry {
        let e = &guide::entries()[i];
        let rt = &self.guide_rt[i];
        let st = self.guide_status(i);
        let map = self.guide_maps[i].as_ref().filter(|_| self.dashboard.bmw());
        let (value, failed) = match &rt.failed {
            Some(why) => (why.clone(), true),
            None => (rt.value.clone(), false),
        };
        GuideEntry {
            index: i as i32,
            code: e.code.as_str().into(),
            group: e.group.as_str().into(),
            kind: e.kind.as_str().into(),
            name: e.name.as_str().into(),
            api: e.api.as_str().into(),
            function: e.function.as_str().into(),
            why: e.why.as_str().into(),
            role: e.role.as_str().into(),
            values: if self.dashboard.bmw() { e.values.as_str().into() } else { Default::default() },
            ideal: if self.dashboard.bmw() { e.ideal.as_str().into() } else { Default::default() },
            meaning: if self.dashboard.bmw() { e.meaning.as_str().into() } else { Default::default() },
            note: if self.dashboard.bmw() { e.note.as_str().into() } else { Default::default() },
            map: map.cloned().unwrap_or_default(),
            has_map: map.is_some(),
            supported: st.supported,
            lib: st.lib,
            car: match st.car {
                Some(true) => 2,
                Some(false) => 0,
                None => 1,
            },
            usable: st.lib && st.car != Some(false),
            support_note: st.note.into(),
            can_read: st.readable && st.car != Some(false),
            can_graph: e.graphable(),
            value: value.into(),
            value_at: rt.value_at.clone().into(),
            value_failed: failed,
            reading: rt.pending,
            graphing: self.graph == Some(i),
            ..Default::default()
        }
    }

    /// Rebuilds the guide list: per SID group a header, then its cards unless the
    /// group is collapsed. Groups with no card left after the filter are hidden.
    fn build_guide(&mut self) {
        let all = guide::entries();
        let filter = self.ui.upgrade().map(|ui| ui.global::<AppState>().get_guide_filter()).unwrap_or(0);
        let status: Vec<GuideStatus> = (0..all.len()).map(|i| self.guide_status(i)).collect();
        let supported: Vec<bool> = status.iter().map(|s| s.supported).collect();
        let mut groups: Vec<&str> = Vec::new();
        for e in all {
            if !groups.contains(&e.group.as_str()) {
                groups.push(&e.group);
            }
        }
        groups.sort(); // "SID $01 …" … "SID $0A …": by service number
        let mut rows: Vec<GuideEntry> = Vec::new();
        for group in groups {
            let cards: Vec<usize> = (0..all.len())
                .filter(|&i| all[i].group == group)
                .filter(|&i| match filter {
                    1 => supported[i],
                    2 => !supported[i],
                    3 => status[i].lib,
                    4 => status[i].car == Some(true),
                    _ => true,
                })
                .collect();
            if cards.is_empty() {
                continue;
            }
            let collapsed = self.guide_collapsed.contains(group);
            rows.push(GuideEntry {
                is_header: true,
                group: group.into(),
                count: cards.len() as i32,
                count_supported: cards.iter().filter(|&&i| supported[i]).count() as i32,
                count_lib: cards.iter().filter(|&&i| status[i].lib).count() as i32,
                count_car: cards.iter().filter(|&&i| status[i].car == Some(true)).count() as i32,
                collapsed,
                index: -1,
                ..Default::default()
            });
            if !collapsed {
                rows.extend(cards.iter().map(|&i| self.guide_row(i)));
            }
        }
        self.guide.set_vec(rows);
        let n_supported = supported.iter().filter(|s| **s).count() as i32;
        self.with_state(|s| {
            s.set_guide_count_all(all.len() as i32);
            s.set_guide_count_supported(n_supported);
            s.set_guide_count_lib(status.iter().filter(|s| s.lib).count() as i32);
            s.set_guide_count_car(status.iter().filter(|s| s.car == Some(true)).count() as i32);
        });
    }

    fn guide_toggle_group(&mut self, group: SharedString) {
        let group = group.to_string();
        if !self.guide_collapsed.remove(&group) {
            self.guide_collapsed.insert(group);
        }
        self.build_guide();
    }

    fn guide_collapse_all(&mut self, collapse: bool) {
        self.guide_collapsed = if collapse { guide::entries().iter().map(|e| e.group.clone()).collect() } else { BTreeSet::new() };
        self.build_guide();
    }

    /// Updates the rows in place (keeps the scroll position); rebuilds when support changed.
    fn refresh_guide(&mut self) {
        let mut rebuild = false;
        for row in 0..self.guide.row_count() {
            let Some(old) = self.guide.row_data(row).filter(|r| !r.is_header) else { continue };
            let new = self.guide_row(old.index as usize);
            rebuild |= new.supported != old.supported || new.car != old.car;
            if new != old {
                self.guide.set_row_data(row, new);
            }
        }
        if rebuild {
            self.build_guide();
        }
    }

    fn guide_filter_changed(&mut self) {
        self.build_guide();
    }

    fn guide_read(&mut self, index: i32) {
        let i = index as usize;
        let Some(e) = guide::entries().get(i) else { return };
        if self.session.is_none() || !self.connected || !self.guide_status(i).can_use() {
            return;
        }
        match e.action() {
            guide::Read::Service(Service::Vin) => self.read_info(), // keeps the Vehicle info page in step
            guide::Read::Service(svc) => {
                if let Some(s) = &self.session {
                    s.send(Command::Request(svc));
                }
            }
            guide::Read::Dtcs(_) => self.read_dtcs(),
            guide::Read::None | guide::Read::ClearDtcs => return,
        }
        self.guide_rt[i].pending = true;
        self.guide_rt[i].failed = None;
        self.refresh_guide();
    }

    fn guide_graph(&mut self, index: i32) {
        let i = index as usize;
        let Some(e) = guide::entries().get(i) else { return };
        if self.graph == Some(i) {
            self.graph = None;
        } else if self.connected && e.graphable() && self.guide_status(i).can_use() {
            self.graph = Some(i);
            self.graph_hist.clear();
            self.with_state(|s| {
                s.set_guide_graph_line("".into());
                s.set_guide_graph_area("".into());
                s.set_guide_graph_span("".into());
                s.set_guide_graph_now("--".into());
                s.set_guide_graph_min("--".into());
                s.set_guide_graph_max("--".into());
            });
        } else {
            return;
        }
        self.apply_polling();
        self.refresh_guide();
    }

    fn guide_value(&mut self, service: Service, value: &Value, at: Duration) {
        let mut changed = false;
        for (i, e) in guide::entries().iter().enumerate() {
            if e.service() != Some(service) {
                continue;
            }
            let rt = &mut self.guide_rt[i];
            if let Value::Number { value: v, .. } = value {
                self.dashboard.sample(i, at.as_secs_f64(), *v);
            }
            rt.value = value.to_string();
            rt.value_at = clock();
            rt.failed = None;
            rt.pending = false;
            changed = true;

            if self.graph == Some(i) {
                if let Value::Number { value: v, unit } = value {
                    let t = at.as_secs_f64();
                    self.graph_hist.push(t, *v);
                    let (line, area) = self.graph_hist.paths(t);
                    let span = self.graph_hist.span(t);
                    let stats = self.graph_hist.stats();
                    let fmt = |x: f64| format!("{x:.1} {unit}");
                    self.with_state(|s| {
                        s.set_guide_graph_line(line.into());
                        s.set_guide_graph_area(area.into());
                        s.set_guide_graph_span(format!("−{span:.0} s").into());
                        s.set_guide_graph_now(fmt(*v).into());
                        if let Some(st) = stats {
                            s.set_guide_graph_min(fmt(st.min).into());
                            s.set_guide_graph_max(fmt(st.max).into());
                        }
                    });
                }
            }
        }
        if changed {
            self.refresh_guide();
        }
    }

    /// The fault memory was read (by the guide, the Fault codes page or the watch).
    fn guide_dtcs(&mut self, list: &[Dtc]) {
        for (i, e) in guide::entries().iter().enumerate() {
            let guide::Read::Dtcs(status) = e.action() else { continue };
            let codes: Vec<&str> = list.iter().filter(|d| d.status == status).map(|d| d.code.as_str()).collect();
            let rt = &mut self.guide_rt[i];
            rt.value = if codes.is_empty() { "No codes".into() } else { codes.join("  ") };
            rt.value_at = clock();
            rt.failed = None;
            rt.pending = false;
        }
        self.refresh_guide();
    }

    /// A read failed. `service` None: the fault memory read.
    fn guide_error(&mut self, service: Option<Service>, error: &DiagError) {
        // The ECU answered, but not with the value: it does not support the request.
        let refused = match error {
            DiagError::Unsupported(_) => true,
            DiagError::Obd(st) => st.is_refusal(),
            _ => false,
        };
        let mut changed = false;
        for (i, e) in guide::entries().iter().enumerate() {
            let matches = match (service, e.action()) {
                (Some(s), guide::Read::Service(es)) => s == es,
                (None, guide::Read::Dtcs(_)) => true,
                _ => false,
            };
            let dashboard = matches && self.dashboard.active.is_some_and(|v| self.dashboard.indices(v).any(|j| i == j));
            let rt = &mut self.guide_rt[i];
            if !matches || (!dashboard && !rt.pending && self.graph != Some(i)) {
                continue;
            }
            rt.pending = false;
            rt.failed = Some(error.to_string());
            rt.value_at = clock();
            rt.refused |= refused;
            if refused && self.graph == Some(i) {
                self.graph = None;
                self.apply_polling();
            }
            changed = true;
        }
        if changed {
            self.refresh_guide();
        }
    }

    /// The connection went away: the worker keeps its poll list, so clear it
    /// or polling would resume by itself on the next connect.
    fn stop_polling_on_drop(&mut self) {
        let was = self.live_page || self.graph.is_some() || self.dashboard.active.is_some();
        self.dashboard.active = None;
        self.render_dashboard();
        self.polling_stopped();
        if was {
            if let Some(s) = &self.session {
                s.send(Command::StopLive);
            }
        }
        for rt in &mut self.guide_rt {
            rt.pending = false;
        }
        self.refresh_guide();
    }

    // ---- simulator -------------------------------------------------------------------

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

    fn sim_add_dtc(&mut self, code: SharedString) {
        let Some(sim) = self.session.as_ref().and_then(|s| s.sim()) else { return };
        sim.update(|v| {
            if !v.dtcs.iter().any(|d| d.code == code.as_str()) {
                v.dtcs.push(Dtc::new(&code, DtcStatus::Stored));
            }
        });
        self.info(format!("Simulator: stored {code} in the ECU's fault memory"));
        self.sync_sim_dtcs();
    }

    fn sim_clear_dtcs(&mut self) {
        let Some(sim) = self.session.as_ref().and_then(|s| s.sim()) else { return };
        sim.update(|v| v.dtcs.clear());
        self.info("Simulator: fault memory cleared");
        self.sync_sim_dtcs();
    }

    /// Shows what the simulated ECU has stored (it can add P0217 by itself).
    fn sync_sim_dtcs(&mut self) {
        let Some(sim) = self.session.as_ref().and_then(|s| s.sim()) else { return };
        let text = sim.get().dtcs.iter().map(|d| d.code.as_str()).collect::<Vec<_>>().join("  ");
        if text != self.sim_dtcs_text {
            self.with_state(|s| s.set_sim_dtcs(text.clone().into()));
            self.sim_dtcs_text = text;
        }
    }

    // ---- bus & history -----------------------------------------------------------------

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

    // ---- session events ------------------------------------------------------------------

    fn tick(&mut self) {
        self.sync_dashboard();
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
            self.sync_sim_dtcs();
        }
        self.notices.tick(Instant::now());
        self.sync_window_state();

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
            Event::Error { context, error } => self.on_error(context, error),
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
                if !on && !self.live_page && self.graph.is_none() {
                    self.polling_stopped();
                }
                self.live_arrivals.clear();
                if on {
                    self.info("Live polling started");
                } else {
                    self.with_state(|s| s.set_live_rate("".into()));
                    self.info("Live polling stopped");
                }
            }
            Event::Ds2Response { request, response } => {
                self.info(format!("DS2 {} → {}", bus::hex(&request), bus::hex(&response)));
            }
            Event::Dtcs { list, new, cleared, baseline, .. } => self.on_dtcs(list, new, cleared, baseline),
            Event::CarSupport(cs) => {
                if let Some(c) = &cs {
                    let n = (0..=255u8).filter(|&p| p != 0 && c.get(0x01, p) == Some(true)).count();
                    self.info(format!("The car lists {n} current-data PIDs"));
                }
                self.car_support = cs;
                self.render_dashboard();
                if self.dashboard.active.is_some() {
                    self.apply_polling();
                }
                self.build_guide();
            }
            Event::DtcsUnavailable(why) => {
                self.guide_error(None, &DiagError::Unsupported(why.clone()));
                self.with_state(|s| s.set_dtc_reading(false));
                self.console_answer(ConsoleReq::Dtcs, false, why.clone());
                if !self.dtc_unavailable_noted {
                    self.dtc_unavailable_noted = true;
                    self.warn(format!("Fault memory: {why}"));
                    self.notify_with(Level::Warn, "Fault memory not available", &why, false);
                }
                self.set_dtc_state();
            }
        }
    }

    fn on_error(&mut self, context: String, error: DiagError) {
        let any_service = Service::ALL
            .into_iter()
            .find(|s| s.label() == context)
            .or_else(|| diag_core::obd::by_name(&context).map(|i| Service::Sid(i.sid)));
        if let Some(svc) = any_service {
            let before = self.dashboard_services();
            self.guide_error(Some(svc), &error);
            if before != self.dashboard_services() {
                self.apply_polling();
            }
            self.render_dashboard();
        }
        if any_service.is_some_and(|s| matches!(s, Service::Sid(_))) {
            // Shown on its card; the log would fill up while a graph polls.
            return;
        }
        if context == "Fault codes" {
            self.guide_error(None, &error);
        }
        if let Some(svc) = Service::ALL.into_iter().find(|s| s.label() == context) {
            self.console_answer(ConsoleReq::Service(svc), false, error.to_string());
        }
        if context == "Fault codes" || context == "Clear fault codes" {
            self.with_state(|s| s.set_dtc_reading(false));
            self.console_answer(ConsoleReq::Dtcs, false, error.to_string());
            self.warn(format!("{context}: {error}"));
            self.notify_with(Level::Warn, &format!("{context} failed"), &error.to_string(), false);
            return;
        }
        if context == Service::Vin.label() || context == Service::CalId.label() {
            self.info_done();
            self.notify(Level::Warn, &format!("Could not read {context}"), &error.to_string());
        }
        if context == Service::CoolantTemp.label() {
            self.warn(format!("{context}: {error}"));
        } else {
            self.error(format!("{context}: {error}"));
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
                self.connected = true;
                self.dtc_unavailable_noted = false;
                self.dtc_first_seen.clear();
                self.dtc_new.clear();
                self.dtcs.set_vec(Vec::new());
                self.good(format!("Connected · {} · {}", info.protocol, info.detail));
                self.with_state(|s| {
                    s.set_state("connected".into());
                    if s.get_workspace() == Workspace::Normal && info.protocol == Protocol::Iso9141 {
                        s.set_page(11);
                    }
                    s.set_state_detail(format!("{} · {}", info.protocol, info.detail).into());
                    s.set_dtc_last_check("".into());
                    s.set_dtc_reading(self.settings.dtc_watch);
                });
                self.notify_with(Level::Good, "Connected", &format!("{} · {}", info.protocol, info.detail), false);
                for rt in &mut self.guide_rt {
                    *rt = GuideRuntime::default();
                }
                self.build_guide();
                self.set_dtc_state();
                if self.settings.auto_info {
                    self.read_info();
                }
                self.maybe_autolive();
            }
            ConnState::Disconnected => {
                let was = std::mem::replace(&mut self.connected, false);
                if was {
                    self.info("Disconnected");
                }
                self.reading_info = 0;
                self.console_pending.clear();
                self.stop_polling_on_drop();
                self.with_state(|s| {
                    s.set_state("disconnected".into());
                    s.set_state_detail("".into());
                    s.set_live(false);
                    s.set_reading_info(false);
                    s.set_coolant_valid(false);
                    s.set_dtc_reading(false);
                });
                self.set_dtc_state();
            }
            ConnState::Failed(msg) => {
                let lost = msg.starts_with("connection lost");
                self.connected = false;
                self.console_pending.clear();
                self.stop_polling_on_drop();
                self.error(format!("Connection failed: {msg}"));
                self.notify(Level::Error, if lost { "Connection lost" } else { "Connection failed" }, &msg);
                self.with_state(|s| {
                    s.set_state("failed".into());
                    s.set_state_detail(msg.into());
                    s.set_live(false);
                    s.set_dtc_reading(false);
                });
                self.set_dtc_state();
            }
        }
    }

    fn on_value(&mut self, service: Service, value: Value, at: Duration) {
        self.console_answer(ConsoleReq::Service(service), true, value.to_string());
        self.guide_value(service, &value, at);
        if self.dashboard.active.is_some() {
            self.render_dashboard();
        }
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
                let now = Instant::now();
                self.live_arrivals.push_back(now);
                while self.live_arrivals.front().is_some_and(|t| now.duration_since(*t) > Duration::from_secs(5)) {
                    self.live_arrivals.pop_front();
                }
                let rate = match (self.live_arrivals.front(), self.live_arrivals.len()) {
                    (Some(first), n) if n >= 2 => {
                        let span = now.duration_since(*first).as_secs_f64();
                        format!("{:.1} /s", (n - 1) as f64 / span.max(0.001))
                    }
                    _ => String::new(),
                };

                let t = at.as_secs_f64();
                self.coolant.push(t, *value);
                let stats = self.coolant.stats();
                let (line, area) = self.coolant.paths(t);
                let span = self.coolant.span(t);
                self.with_state(|s| {
                    s.set_coolant(*value as f32);
                    s.set_coolant_valid(true);
                    s.set_live_rate(rate.into());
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
            (Service::Sid(_), _) => {} // shown on its card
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
        if self.bus.row_count() > self.settings.bus_max() {
            self.bus.remove(self.settings.bus_max());
        }
    }
}

fn main() -> Result<(), slint::PlatformError> {
    // The screenshot tour must not touch the user's settings.
    if let Some(dir) = std::env::var_os("EASYDIAG_SNAPSHOT_DIR") {
        if std::env::var_os("EASYDIAG_CONFIG").is_none() {
            std::env::set_var("EASYDIAG_CONFIG", std::path::Path::new(&dir).join("settings.conf"));
        }
    }

    let ui = AppWindow::new()?;
    let ctl = Rc::new(RefCell::new(Controller::new(&ui)));
    let s = ui.global::<AppState>();

    macro_rules! on {
        ($setter:ident, $method:ident) => {{
            let ctl = ctl.clone();
            s.$setter(move || ctl.borrow_mut().$method());
        }};
        ($setter:ident, $method:ident, arg) => {{
            let ctl = ctl.clone();
            s.$setter(move |a| ctl.borrow_mut().$method(a));
        }};
    }
    on!(on_edit_garage, edit_garage, arg);
    on!(on_connect, connect);
    on!(on_disconnect, disconnect);
    on!(on_refresh_ports, refresh_ports);
    on!(on_port_selected, port_selected);
    on!(on_clear_log, clear_log);
    on!(on_read_info, read_info);
    on!(on_toggle_live, toggle_live);
    on!(on_clear_history, clear_history);
    on!(on_read_dtcs, read_dtcs);
    on!(on_clear_dtcs, clear_dtcs);
    on!(on_toggle_notices, toggle_notices);
    on!(on_dismiss_popup, dismiss_popup, arg);
    on!(on_clear_notices, clear_notices);
    on!(on_clear_bus, clear_bus);
    on!(on_console_send, console_send);
    on!(on_console_clear, console_clear);
    on!(on_guide_read, guide_read, arg);
    on!(on_guide_graph, guide_graph, arg);
    on!(on_guide_filter_changed, guide_filter_changed);
    on!(on_guide_toggle_group, guide_toggle_group, arg);
    on!(on_guide_collapse_all, guide_collapse_all, arg);
    on!(on_sim_changed, apply_sim);
    on!(on_sim_add_dtc, sim_add_dtc, arg);
    on!(on_sim_clear_dtcs, sim_clear_dtcs);
    on!(on_settings_changed, settings_changed);
    on!(on_reset_settings, reset_settings);
    on!(on_workspace_changed, workspace_changed);
    on!(on_toggle_fullscreen, toggle_fullscreen);
    on!(on_minimize, minimize);
    on!(on_toggle_maximize, toggle_maximize);
    on!(on_drag_window, drag_window);
    on!(on_resize_window, resize_window, arg);
    on!(on_quit, quit);

    let timer = Timer::default();
    {
        let ctl = ctl.clone();
        timer.start(TimerMode::Repeated, Duration::from_millis(33), move || ctl.borrow_mut().tick());
    }

    // Dev aid: EASYDIAG_SNAPSHOT_DIR=dir runs a scripted tour against the
    // virtual ECU, saves one picture per page and quits.
    let _tour = std::env::var_os("EASYDIAG_SNAPSHOT_DIR").map(|dir| snapshot::start_tour(&ui, dir.into()));

    ui.run()?;
    drop(timer);
    ctl.borrow_mut().session = None; // disconnect and join the worker before exit
    Ok(())
}
