//! A worker thread that owns one backend. The UI sends [`Command`]s and gets
//! [`Event`]s; it never blocks on the car.

use crate::backend::{self, BackendConfig, Capabilities, CarSupport, ConnectInfo, DiagBackend, Protocol, Service, Value};
use crate::dtc::{Dtc, DtcWatch};
use crate::line::TapEvent;
use crate::sim::SimControls;
use crate::{DiagError, Result};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub enum Command {
    Connect(Protocol),
    Disconnect,
    Request(Service),
    /// Poll these services every `period` while connected.
    StartLive { services: Vec<Service>, period: Duration },
    StopLive,
    Ds2Raw { addr: u8, payload: Vec<u8> },
    /// Read the fault memory now.
    ReadDtcs,
    /// Clear the fault memory, then read it back.
    ClearDtcs,
    /// Watch the fault memory: read it on connect (the baseline), then every
    /// `period`, and report what changed. `None` switches the watch off.
    WatchDtcs(Option<Duration>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConnState {
    Disconnected,
    Connecting(Protocol),
    Connected(ConnectInfo),
    Failed(String),
}

#[derive(Debug, Clone)]
pub enum Event {
    State(ConnState),
    Value { service: Service, value: Value, at: Duration },
    Ds2Response { request: Vec<u8>, response: Vec<u8> },
    Error { context: String, error: DiagError },
    Frame(TapEvent),
    /// Live polling switched on or off.
    Live(bool),
    /// The fault memory as just read. `baseline` is the first read after
    /// connecting; `new` and `cleared` are relative to the previous read.
    Dtcs { list: Vec<Dtc>, new: Vec<Dtc>, cleared: Vec<Dtc>, baseline: bool, at: Duration },
    /// This backend cannot read the fault memory; the watch is off for this connection.
    DtcsUnavailable(String),
    /// After each connect: what the vehicle listed in its "PIDs supported"
    /// answers, `None` when the backend cannot tell.
    CarSupport(Option<CarSupport>),
}

pub struct Session {
    cmd: Option<Sender<Command>>,
    events: Receiver<Event>,
    cancel: Arc<AtomicBool>,
    caps: Capabilities,
    sim: Option<SimControls>,
    thread: Option<JoinHandle<()>>,
}

impl Session {
    /// Opens the backend for `cfg` and starts its worker.
    pub fn start(cfg: &BackendConfig) -> Result<Session> {
        Ok(Session::with_backend(backend::open(cfg)?))
    }

    pub fn with_backend(mut backend: Box<dyn DiagBackend>) -> Session {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let (evt_tx, evt_rx) = crossbeam_channel::unbounded();
        {
            let evt_tx = evt_tx.clone();
            backend.set_frame_tap(Some(Arc::new(move |ev| {
                let _ = evt_tx.send(Event::Frame(ev));
            })));
        }
        let cancel = backend.cancel_flag();
        let caps = backend.capabilities();
        let sim = backend.sim();
        let thread = std::thread::Builder::new()
            .name("diag-session".into())
            .spawn(move || Worker::new(backend, evt_tx).run(cmd_rx))
            .expect("spawn session worker");
        Session { cmd: Some(cmd_tx), events: evt_rx, cancel, caps, sim, thread: Some(thread) }
    }

    pub fn send(&self, cmd: Command) {
        if matches!(cmd, Command::Disconnect) {
            // Abort whatever is blocking the worker so the disconnect runs now.
            self.cancel.store(true, Ordering::Relaxed);
        }
        if let Some(tx) = &self.cmd {
            let _ = tx.send(cmd);
        }
    }

    pub fn events(&self) -> &Receiver<Event> {
        &self.events
    }

    pub fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    pub fn sim(&self) -> Option<&SimControls> {
        self.sim.as_ref()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cmd.take(); // closes the channel: the worker disconnects and exits
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Worker {
    backend: Box<dyn DiagBackend>,
    events: Sender<Event>,
    epoch: Instant,
    connected: bool,
    live: Option<(Vec<Service>, Duration)>,
    next_poll: Instant,
    dtc_watch: DtcWatch,
    dtc_period: Option<Duration>,
    /// False once the backend said it can't read DTCs, until the next connect.
    dtc_supported: bool,
    next_dtc: Instant,
    /// Last time the line carried a request, for the keep-alive.
    last_io: Instant,
}

/// Fault-memory check period until the UI says otherwise.
pub const DEFAULT_DTC_PERIOD: Duration = Duration::from_secs(15);
const DTC_CONTEXT: &str = "Fault codes";

impl Worker {
    fn new(backend: Box<dyn DiagBackend>, events: Sender<Event>) -> Self {
        Worker {
            backend,
            events,
            epoch: Instant::now(),
            connected: false,
            live: None,
            next_poll: Instant::now(),
            dtc_watch: DtcWatch::default(),
            dtc_period: Some(DEFAULT_DTC_PERIOD),
            dtc_supported: true,
            next_dtc: Instant::now(),
            last_io: Instant::now(),
        }
    }

    fn emit(&self, e: Event) {
        let _ = self.events.send(e);
    }

    fn run(mut self, cmds: Receiver<Command>) {
        loop {
            let cmd = match self.next_deadline() {
                Some(at) => cmds.recv_timeout(at.saturating_duration_since(Instant::now())),
                None => cmds.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match cmd {
                Ok(c) => self.handle(c),
                Err(RecvTimeoutError::Timeout) => {
                    let now = Instant::now();
                    if self.live.is_some() && now >= self.next_poll {
                        self.poll_live();
                    }
                    if self.watching() && Instant::now() >= self.next_dtc {
                        self.read_dtcs();
                    }
                    if self.keep_alive_at().is_some_and(|at| Instant::now() >= at) {
                        self.keep_alive();
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        let _ = self.backend.disconnect();
    }

    fn watching(&self) -> bool {
        self.connected && self.dtc_supported && self.dtc_period.is_some()
    }

    /// When the worker has to wake up on its own: next live poll, DTC check or keep-alive.
    fn next_deadline(&self) -> Option<Instant> {
        let live = (self.connected && self.live.is_some()).then_some(self.next_poll);
        let dtc = self.watching().then_some(self.next_dtc);
        [live, dtc, self.keep_alive_at()].into_iter().flatten().min()
    }

    /// When the line will have been quiet long enough to need a keep-alive.
    fn keep_alive_at(&self) -> Option<Instant> {
        if !self.connected {
            return None;
        }
        self.backend.keep_alive_period().map(|p| self.last_io + p)
    }

    /// Nothing else talked to the ECU for a while: ask it something so it
    /// keeps the session. No answer means the ECU is gone (ignition off,
    /// cable pulled), so the connection is reported lost.
    fn keep_alive(&mut self) {
        self.last_io = Instant::now();
        match self.backend.keep_alive() {
            Ok(()) | Err(DiagError::Cancelled) => {}
            Err(DiagError::Io(msg)) => self.lost("Keep-alive", msg),
            Err(e) => self.lost("Keep-alive", format!("the ECU stopped answering ({e})")),
        }
    }

    /// Reads the fault memory and reports it with what changed.
    fn read_dtcs(&mut self) {
        self.last_io = Instant::now();
        self.next_dtc = Instant::now() + self.dtc_period.unwrap_or(DEFAULT_DTC_PERIOD);
        match self.backend.read_dtcs() {
            Ok(list) => {
                let baseline = !self.dtc_watch.has_baseline();
                let diff = self.dtc_watch.update(&list);
                self.emit(Event::Dtcs { list, new: diff.new, cleared: diff.cleared, baseline, at: self.epoch.elapsed() });
            }
            Err(DiagError::Unsupported(why)) => {
                self.dtc_supported = false;
                self.emit(Event::DtcsUnavailable(why));
            }
            Err(DiagError::Cancelled) => {}
            Err(DiagError::Io(msg)) => self.lost(DTC_CONTEXT, msg),
            Err(error) => self.emit(Event::Error { context: DTC_CONTEXT.into(), error }),
        }
    }

    fn handle(&mut self, cmd: Command) {
        match cmd {
            Command::Connect(p) => {
                self.emit(Event::State(ConnState::Connecting(p)));
                let _ = self.backend.disconnect();
                match self.backend.connect(p) {
                    Ok(info) => {
                        self.last_io = Instant::now();
                        self.connected = true;
                        self.dtc_watch.reset();
                        self.dtc_supported = true;
                        self.emit(Event::State(ConnState::Connected(info)));
                        let support = self.backend.car_support();
                        self.emit(Event::CarSupport(support));
                        if self.dtc_period.is_some() {
                            self.read_dtcs(); // the baseline
                        }
                    }
                    Err(e) => {
                        self.connected = false;
                        let _ = self.backend.disconnect();
                        self.emit(Event::State(match e {
                            DiagError::Cancelled => ConnState::Disconnected,
                            e => ConnState::Failed(e.to_string()),
                        }));
                    }
                }
            }
            Command::Disconnect => {
                self.connected = false;
                let _ = self.backend.disconnect();
                self.emit(Event::State(ConnState::Disconnected));
            }
            Command::Request(s) => self.request(s),
            Command::StartLive { services, period } => {
                self.live = Some((services, period));
                self.next_poll = Instant::now();
                self.emit(Event::Live(true));
            }
            Command::StopLive => {
                self.live = None;
                self.emit(Event::Live(false));
            }
            Command::ReadDtcs => {
                if self.connected {
                    self.dtc_supported = true; // a manual read retries
                    self.read_dtcs();
                }
            }
            Command::ClearDtcs => match {
                self.last_io = Instant::now();
                self.backend.clear_dtcs()
            } {
                Ok(()) => self.read_dtcs(),
                Err(DiagError::Unsupported(why)) => self.emit(Event::DtcsUnavailable(why)),
                Err(DiagError::Cancelled) => {}
                Err(error) => self.emit(Event::Error { context: "Clear fault codes".into(), error }),
            },
            Command::WatchDtcs(period) => {
                self.dtc_period = period;
                self.next_dtc = Instant::now() + period.unwrap_or(DEFAULT_DTC_PERIOD);
                if period.is_some() && self.connected && !self.dtc_watch.has_baseline() {
                    self.read_dtcs();
                }
            }
            Command::Ds2Raw { addr, payload } => match {
                self.last_io = Instant::now();
                self.backend.ds2_raw(addr, &payload)
            } {
                Ok(response) => self.emit(Event::Ds2Response { request: payload, response }),
                Err(error) => self.emit(Event::Error { context: "DS2 request".into(), error }),
            },
        }
    }

    fn request(&mut self, service: Service) {
        self.last_io = Instant::now();
        match self.backend.request(service) {
            Ok(value) => self.emit(Event::Value { service, value, at: self.epoch.elapsed() }),
            Err(DiagError::Cancelled) => {}
            Err(DiagError::Io(msg)) => self.lost(service.label(), msg),
            Err(error) => self.emit(Event::Error { context: service.label().into(), error }),
        }
    }

    /// The port itself failed (cable unplugged, adapter reset): the
    /// connection is gone, so stop polling and say why.
    fn lost(&mut self, context: &str, msg: String) {
        self.connected = false;
        if self.live.take().is_some() {
            self.emit(Event::Live(false));
        }
        let _ = self.backend.disconnect();
        self.emit(Event::Error { context: context.into(), error: DiagError::Io(msg.clone()) });
        self.emit(Event::State(ConnState::Failed(format!("connection lost: {msg}"))));
    }

    fn poll_live(&mut self) {
        let Some((services, period)) = self.live.clone() else { return };
        for s in services {
            self.request(s);
            if !self.connected {
                return;
            }
        }
        self.next_poll = Instant::now() + period;
    }
}
