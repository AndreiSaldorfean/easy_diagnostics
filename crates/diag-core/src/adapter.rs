//! Backend for adapters that run libOBD2 themselves (STM32F4/G4, ESP32, ...),
//! spoken to over the [`crate::bridge`] protocol on any [`ByteStream`].
//!
//! [`serve`] is the other half: it exposes any [`DiagBackend`] as an adapter.
//! It is the reference the firmware bridge follows, and it lets the tests run
//! the adapter path end to end against the virtual ECU.

use crate::backend::{Capabilities, ConnectInfo, DiagBackend, Protocol, Service, Value};
use crate::bridge::{Deframer, Message};
use crate::line::FrameTap;
use crate::{DiagError, ObdStatus, Result};
use std::io::{ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HELLO_TIMEOUT: Duration = Duration::from_secs(2);
/// 5-baud init alone takes about 2.5 s; leave room for the adapter's retries.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// libOBD2 waits up to P2 max (5 s) per message.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);

/// A bidirectional byte stream to an adapter (USB CDC, UART, TCP, a test pipe...).
pub trait ByteStream: Send {
    fn open(&mut self) -> Result<()> {
        Ok(())
    }
    fn write_all(&mut self, data: &[u8]) -> Result<()>;
    /// Reads what is available within `timeout`; `Ok(0)` when nothing came.
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize>;
}

/// An adapter on a serial port (USB CDC shows up as /dev/ttyACM*).
pub struct SerialStream {
    path: String,
    baud: u32,
    port: Option<Box<dyn serialport::SerialPort>>,
}

impl SerialStream {
    pub fn new(path: String, baud: u32) -> Self {
        SerialStream { path, baud, port: None }
    }
}

impl ByteStream for SerialStream {
    fn open(&mut self) -> Result<()> {
        if self.port.is_none() {
            self.port = Some(serialport::new(&self.path, self.baud).timeout(Duration::from_millis(20)).open()?);
        }
        Ok(())
    }

    fn write_all(&mut self, data: &[u8]) -> Result<()> {
        let p = self.port.as_mut().ok_or(DiagError::NotConnected)?;
        p.write_all(data)?;
        p.flush()?;
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize> {
        let p = self.port.as_mut().ok_or(DiagError::NotConnected)?;
        p.set_timeout(timeout.max(Duration::from_millis(1)))?;
        match p.read(buf) {
            Ok(n) => Ok(n),
            Err(e) if e.kind() == ErrorKind::TimedOut => Ok(0),
            Err(e) => Err(e.into()),
        }
    }
}

#[derive(Debug, Clone)]
struct AdapterInfo {
    fw: (u8, u8),
    protocols: Vec<Protocol>,
    services: Vec<Service>,
    dtcs: bool,
    name: String,
}

pub struct AdapterBackend<T: ByteStream> {
    stream: T,
    label: String,
    seq: u8,
    deframer: Deframer,
    cancel: Arc<AtomicBool>,
    tap: Option<FrameTap>,
    info: Option<AdapterInfo>,
    connected: Option<Protocol>,
}

impl<T: ByteStream> AdapterBackend<T> {
    pub fn new(stream: T, label: &str) -> Self {
        AdapterBackend {
            stream,
            label: label.to_string(),
            seq: 0,
            deframer: Deframer::default(),
            cancel: Arc::new(AtomicBool::new(false)),
            tap: None,
            info: None,
            connected: None,
        }
    }

    /// Sends `msg` and waits for the reply with the same sequence number.
    fn transact(&mut self, msg: Message, timeout: Duration) -> Result<Message> {
        self.seq = self.seq.wrapping_add(1).max(1);
        let seq = self.seq;
        self.stream.write_all(&msg.encode(seq))?;

        let end = Instant::now() + timeout;
        let mut buf = [0u8; 256];
        while Instant::now() < end {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(DiagError::Cancelled);
            }
            let n = self.stream.read(&mut buf, Duration::from_millis(20))?;
            for frame in self.deframer.push(&buf[..n]) {
                match Message::decode(&frame) {
                    Ok((_, Message::FrameTap(ev))) => {
                        if let Some(tap) = &self.tap {
                            tap(ev);
                        }
                    }
                    Ok((_, Message::Log(_))) => {}
                    Ok((s, reply)) if s == seq => return Ok(reply),
                    Ok(_) | Err(_) => {} // stale reply or line noise
                }
            }
        }
        Err(DiagError::Io("adapter did not answer".into()))
    }

    fn result(&mut self, msg: Message, timeout: Duration) -> Result<Vec<u8>> {
        match self.transact(msg, timeout)? {
            Message::Result { status, data } => {
                status.into_result()?;
                Ok(data)
            }
            other => Err(DiagError::Protocol(format!("unexpected reply {other:?}"))),
        }
    }

    fn hello(&mut self) -> Result<()> {
        self.stream.open()?;
        if self.info.is_some() {
            return Ok(());
        }
        match self.transact(Message::Hello, HELLO_TIMEOUT)? {
            Message::HelloAck { fw, protocols, services, name } => {
                self.info = Some(AdapterInfo {
                    fw,
                    protocols: Protocol::ALL.into_iter().filter(|p| protocols & (1 << p.wire_id()) != 0).collect(),
                    services: Service::ALL.into_iter().filter(|s| services & (1 << s.sid()) != 0).collect(),
                    dtcs: services & crate::bridge::SERVICE_MASK_DTC != 0,
                    name,
                });
                Ok(())
            }
            other => Err(DiagError::Protocol(format!("expected HELLO_ACK, got {other:?}"))),
        }
    }

    fn ensure_connected(&self) -> Result<()> {
        self.connected.map(|_| ()).ok_or(DiagError::NotConnected)
    }
}

impl<T: ByteStream> DiagBackend for AdapterBackend<T> {
    fn capabilities(&self) -> Capabilities {
        match &self.info {
            Some(i) => Capabilities {
                backend: format!("{} v{}.{} on {}", i.name, i.fw.0, i.fw.1, self.label),
                protocols: i.protocols.clone(),
                services: i.services.clone(),
                all_services: false,
                ds2_raw: i.protocols.contains(&Protocol::Ds2),
                dtcs: i.dtcs,
                simulated: false,
            },
            // Unknown until the adapter says hello on connect.
            None => Capabilities {
                backend: format!("Adapter on {}", self.label),
                protocols: Protocol::ALL.to_vec(),
                services: Service::ALL.to_vec(),
                all_services: false,
                ds2_raw: true,
                dtcs: true,
                simulated: false,
            },
        }
    }

    fn connect(&mut self, protocol: Protocol) -> Result<ConnectInfo> {
        self.cancel.store(false, Ordering::Relaxed);
        self.connected = None;
        self.hello()?;
        let info = self.info.clone().unwrap();
        if !info.protocols.contains(&protocol) {
            return Err(DiagError::Unsupported(format!("{protocol} on adapter {}", info.name)));
        }
        self.result(Message::Connect { protocol: protocol.wire_id() }, CONNECT_TIMEOUT)?;
        self.connected = Some(protocol);
        Ok(ConnectInfo { protocol, detail: format!("via {} v{}.{}", info.name, info.fw.0, info.fw.1) })
    }

    fn request(&mut self, service: Service) -> Result<Value> {
        self.ensure_connected()?;
        let data = self.result(Message::Service { sid: service.sid() as u8 }, REQUEST_TIMEOUT)?;
        service.decode(&data)
    }

    fn ds2_raw(&mut self, addr: u8, payload: &[u8]) -> Result<Vec<u8>> {
        self.ensure_connected()?;
        self.result(Message::Ds2Raw { addr, payload: payload.to_vec() }, REQUEST_TIMEOUT)
    }

    fn read_dtcs(&mut self) -> Result<Vec<crate::Dtc>> {
        self.ensure_connected()?;
        if self.info.as_ref().is_some_and(|i| !i.dtcs) {
            return Err(DiagError::Unsupported(crate::backend::NO_DTC_SUPPORT.into()));
        }
        Ok(crate::dtc::decode_list(&self.result(Message::ReadDtcs, REQUEST_TIMEOUT)?))
    }

    fn clear_dtcs(&mut self) -> Result<()> {
        self.ensure_connected()?;
        if self.info.as_ref().is_some_and(|i| !i.dtcs) {
            return Err(DiagError::Unsupported(crate::backend::NO_DTC_SUPPORT.into()));
        }
        self.result(Message::ClearDtcs, REQUEST_TIMEOUT).map(|_| ())
    }

    fn disconnect(&mut self) -> Result<()> {
        if self.connected.take().is_some() {
            self.cancel.store(false, Ordering::Relaxed);
            let _ = self.result(Message::Disconnect, HELLO_TIMEOUT);
        }
        self.cancel.store(false, Ordering::Relaxed);
        Ok(())
    }

    fn set_frame_tap(&mut self, tap: Option<FrameTap>) {
        self.tap = tap;
    }

    fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }
}

/// Runs the adapter side of the bridge protocol on top of `backend` until
/// `stop` is set. This is what the firmware bridge does on the MCU.
pub fn serve(backend: &mut dyn DiagBackend, stream: &mut dyn ByteStream, name: &str, stop: &AtomicBool) -> Result<()> {
    let taps: Arc<Mutex<Vec<crate::line::TapEvent>>> = Arc::default();
    {
        let taps = taps.clone();
        backend.set_frame_tap(Some(Arc::new(move |ev| taps.lock().unwrap().push(ev))));
    }
    let caps = backend.capabilities();
    let mut deframer = Deframer::default();
    let mut buf = [0u8; 256];

    while !stop.load(Ordering::Relaxed) {
        let n = stream.read(&mut buf, Duration::from_millis(20))?;
        for frame in deframer.push(&buf[..n]) {
            let Ok((seq, msg)) = Message::decode(&frame) else { continue };
            let (status, data) = match msg {
                Message::Hello => {
                    let ack = Message::HelloAck {
                        fw: (0, 1),
                        protocols: caps.protocols.iter().fold(0, |m, p| m | (1 << p.wire_id())),
                        services: caps.services.iter().fold(0, |m, s| m | (1 << s.sid()))
                            | if caps.dtcs { crate::bridge::SERVICE_MASK_DTC } else { 0 },
                        name: name.to_string(),
                    };
                    stream.write_all(&ack.encode(seq))?;
                    continue;
                }
                Message::Connect { protocol } => match Protocol::from_wire_id(protocol) {
                    Some(p) => to_wire(backend.connect(p).map(|_| Vec::new())),
                    None => to_wire(Err(DiagError::Unsupported("protocol".into()))),
                },
                Message::Service { sid } => match Service::from_sid(sid as u32) {
                    Some(s) => to_wire(backend.request(s).map(|v| encode_value(s, &v))),
                    None => to_wire(Err(DiagError::Unsupported("service".into()))),
                },
                Message::Ds2Raw { addr, payload } => to_wire(backend.ds2_raw(addr, &payload)),
                Message::Disconnect => to_wire(backend.disconnect().map(|_| Vec::new())),
                Message::ReadDtcs => to_wire(backend.read_dtcs().map(|l| crate::dtc::encode_list(&l))),
                Message::ClearDtcs => to_wire(backend.clear_dtcs().map(|_| Vec::new())),
                _ => continue,
            };
            for ev in taps.lock().unwrap().drain(..) {
                stream.write_all(&Message::FrameTap(ev).encode(0))?;
            }
            stream.write_all(&Message::Result { status, data }.encode(seq))?;
        }
    }
    Ok(())
}

fn to_wire(r: Result<Vec<u8>>) -> (ObdStatus, Vec<u8>) {
    use libobd2_sys::status as st;
    match r {
        Ok(d) => (ObdStatus::default(), d),
        Err(DiagError::Obd(s)) => (s, Vec::new()),
        Err(DiagError::Unsupported(_)) => (ObdStatus { response: st::NOT_SUPPORTED, timeout: 0 }, Vec::new()),
        Err(DiagError::NotConnected) => {
            (ObdStatus { response: st::ERR_PROTOCOL_NOT_FOUND, timeout: 0 }, Vec::new())
        }
        Err(_) => (ObdStatus { response: st::GENERIC_ERROR, timeout: 0 }, Vec::new()),
    }
}

/// The bytes libOBD2 would have returned for a decoded value.
/// Back into libOBD2's response layout, so `Service::decode` reads it on the other side.
fn encode_value(service: Service, v: &Value) -> Vec<u8> {
    match (service, v) {
        // char[20]: 3 pad bytes, then the VIN.
        (Service::Vin, Value::Text(s)) => [&[0u8; 3][..], s.as_bytes()].concat(),
        // char[16 * n]: one $00-padded slot per calibration ID.
        (Service::CalId, Value::Text(s)) => s
            .split(", ")
            .flat_map(|id| {
                let mut slot = [0u8; 16];
                let b = id.as_bytes();
                slot[..b.len().min(16)].copy_from_slice(&b[..b.len().min(16)]);
                slot
            })
            .collect(),
        (_, Value::Text(s)) => s.as_bytes().to_vec(),
        // int16_t, host byte order.
        (_, Value::Number { value, .. }) => (value.round() as i16).to_ne_bytes().to_vec(),
    }
}

/// An in-memory duplex byte pipe, for tests and in-process adapters.
pub fn pipe() -> (PipeEnd, PipeEnd) {
    let (a_tx, a_rx) = crossbeam_channel::unbounded();
    let (b_tx, b_rx) = crossbeam_channel::unbounded();
    (PipeEnd { tx: a_tx, rx: b_rx, pending: Vec::new() }, PipeEnd { tx: b_tx, rx: a_rx, pending: Vec::new() })
}

pub struct PipeEnd {
    tx: crossbeam_channel::Sender<Vec<u8>>,
    rx: crossbeam_channel::Receiver<Vec<u8>>,
    pending: Vec<u8>,
}

impl ByteStream for PipeEnd {
    fn write_all(&mut self, data: &[u8]) -> Result<()> {
        self.tx.send(data.to_vec()).map_err(|_| DiagError::Io("pipe closed".into()))
    }

    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize> {
        if self.pending.is_empty() {
            match self.rx.recv_timeout(timeout) {
                Ok(d) => self.pending = d,
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => return Ok(0),
                Err(_) => return Err(DiagError::Io("pipe closed".into())),
            }
        }
        let n = buf.len().min(self.pending.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }
}
