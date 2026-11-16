//! A worker thread that owns one backend. The UI sends [`Command`]s and gets
//! [`Event`]s; it never blocks on the car.

use crate::backend::{self, BackendConfig, Capabilities, ConnectInfo, DiagBackend, Protocol, Service, Value};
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
}

impl Worker {
    fn new(backend: Box<dyn DiagBackend>, events: Sender<Event>) -> Self {
        Worker { backend, events, epoch: Instant::now(), connected: false, live: None, next_poll: Instant::now() }
    }

    fn emit(&self, e: Event) {
        let _ = self.events.send(e);
    }

    fn run(mut self, cmds: Receiver<Command>) {
        loop {
            let polling = self.connected && self.live.is_some();
            let cmd = if polling {
                cmds.recv_timeout(self.next_poll.saturating_duration_since(Instant::now()))
            } else {
                cmds.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            match cmd {
                Ok(c) => self.handle(c),
                Err(RecvTimeoutError::Timeout) => self.poll_live(),
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        let _ = self.backend.disconnect();
    }

    fn handle(&mut self, cmd: Command) {
        match cmd {
            Command::Connect(p) => {
                self.emit(Event::State(ConnState::Connecting(p)));
                let _ = self.backend.disconnect();
                match self.backend.connect(p) {
                    Ok(info) => {
                        self.connected = true;
                        self.emit(Event::State(ConnState::Connected(info)));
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
            Command::Ds2Raw { addr, payload } => match self.backend.ds2_raw(addr, &payload) {
                Ok(response) => self.emit(Event::Ds2Response { request: payload, response }),
                Err(error) => self.emit(Event::Error { context: "DS2 request".into(), error }),
            },
        }
    }

    fn request(&mut self, service: Service) {
        match self.backend.request(service) {
            Ok(value) => self.emit(Event::Value { service, value, at: self.epoch.elapsed() }),
            Err(DiagError::Cancelled) => {}
            Err(DiagError::Io(msg)) => self.lost(service, msg),
            Err(error) => self.emit(Event::Error { context: service.label().into(), error }),
        }
    }

    /// The port itself failed (cable unplugged, adapter reset): the
    /// connection is gone, so stop polling and say why.
    fn lost(&mut self, service: Service, msg: String) {
        self.connected = false;
        if self.live.take().is_some() {
            self.emit(Event::Live(false));
        }
        let _ = self.backend.disconnect();
        self.emit(Event::Error { context: service.label().into(), error: DiagError::Io(msg.clone()) });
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
