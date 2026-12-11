//! The one interface the UI drives, whatever is underneath.

use crate::dtc::Dtc;
use crate::line::{serial_kline::SerialKLine, virtual_duplex, FrameTap};
use crate::sim::{SimControls, VirtualEcu};
use crate::{adapter, local::LocalLibBackend, DiagError, Result};
use std::fmt;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Protocol {
    /// OBD2 over K-line, ISO 9141-2 (5-baud init).
    Iso9141,
    /// BMW DS2 (9600 8E1, no init).
    Ds2,
}

impl Protocol {
    pub const ALL: [Protocol; 2] = [Protocol::Iso9141, Protocol::Ds2];

    pub fn label(&self) -> &'static str {
        match self {
            Protocol::Iso9141 => "OBD2 · ISO 9141-2",
            Protocol::Ds2 => "BMW DS2",
        }
    }

    pub(crate) fn wire_id(&self) -> u8 {
        match self {
            Protocol::Iso9141 => 0,
            Protocol::Ds2 => 1,
        }
    }

    pub(crate) fn from_wire_id(id: u8) -> Option<Self> {
        Protocol::ALL.into_iter().find(|p| p.wire_id() == id)
    }
}

impl fmt::Display for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// A diagnostic request the UI can make. Mirrors libOBD2's `libobd2_sid_t`.
///
/// The first three are what every backend (adapters included) supports;
/// [`Service::Sid`] is any other libOBD2 service, see [`crate::obd::SIDS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Service {
    Vin,
    CalId,
    CoolantTemp,
    /// Any `libobd2_sid_t` value, decoded with its [`crate::obd::Format`].
    Sid(u32),
}

impl Service {
    pub const ALL: [Service; 3] = [Service::Vin, Service::CalId, Service::CoolantTemp];

    pub fn label(&self) -> &'static str {
        match self {
            Service::Vin => "VIN",
            Service::CalId => "Calibration ID",
            Service::CoolantTemp => "Coolant temperature",
            Service::Sid(n) => crate::obd::by_sid(*n).map(|i| i.name).unwrap_or("unknown libOBD2 service"),
        }
    }

    /// True for values that change while driving and are worth polling.
    pub fn is_live(&self) -> bool {
        match self {
            Service::CoolantTemp => true,
            Service::Sid(n) => crate::obd::by_sid(*n).is_some_and(|i| i.format.is_numeric()),
            _ => false,
        }
    }

    /// libOBD2 `libobd2_sid_t` value; also the id used by the bridge protocol.
    pub fn sid(&self) -> u32 {
        use libobd2_sys::libobd2_sid_t as s;
        match self {
            Service::Vin => s::OBD_GET_VIN,
            Service::CalId => s::OBD_GET_CALID,
            Service::CoolantTemp => s::OBD_GET_COOLANT_TEMP,
            Service::Sid(n) => *n,
        }
    }

    pub fn from_sid(sid: u32) -> Option<Self> {
        Service::ALL
            .into_iter()
            .find(|s| s.sid() == sid)
            .or_else(|| crate::obd::by_sid(sid).map(|i| Service::Sid(i.sid)))
    }

    /// Turns libOBD2's decoded response bytes into a value. Shared by every
    /// backend, so an adapter only has to forward the bytes.
    pub fn decode(&self, raw: &[u8]) -> Result<Value> {
        if let Service::Sid(n) = self {
            let info = crate::obd::by_sid(*n).ok_or_else(|| DiagError::Protocol(format!("unknown libOBD2 service {n}")))?;
            return crate::obd::decode(info, raw);
        }
        let text = |b: &[u8]| -> String { b.iter().filter(|c| c.is_ascii_graphic()).map(|&c| c as char).collect() };
        match self {
            // char[20]: 3 pad bytes, then the 17 VIN characters.
            Service::Vin => Ok(Value::Text(text(raw))),
            // char[16 * n]: n calibration IDs, $00 padded.
            Service::CalId => Ok(Value::Text(
                raw.chunks(16).map(text).filter(|id| !id.is_empty()).collect::<Vec<_>>().join(", "),
            )),
            // int16_t °C in host byte order.
            Service::Sid(_) => unreachable!("decoded above"),
            Service::CoolantTemp => {
                let b: [u8; 2] = raw
                    .get(..2)
                    .and_then(|b| b.try_into().ok())
                    .ok_or_else(|| DiagError::Protocol(format!("coolant: {} bytes, expected 2", raw.len())))?;
                Ok(Value::Number { value: i16::from_ne_bytes(b) as f64, unit: "°C" })
            }
        }
    }
}

impl fmt::Display for Service {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Text(String),
    Number { value: f64, unit: &'static str },
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Text(s) => f.write_str(s),
            Value::Number { value, unit } => {
                let a = value.abs();
                let digits = if value.fract() == 0.0 { 0 } else if a < 1.0 { 3 } else if a < 100.0 { 2 } else { 1 };
                write!(f, "{value:.digits$}")?;
                if unit.is_empty() {
                    Ok(())
                } else {
                    write!(f, " {unit}")
                }
            }
        }
    }
}

/// Which PIDs (test IDs, InfoTypes) the vehicle listed, per service.
///
/// Only services with "PIDs supported" answers can be checked ($01 $02 $05
/// $06 $08 $09); others are not in the map.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CarSupport {
    pids: std::collections::BTreeMap<u8, Box<[bool; 256]>>,
}

impl CarSupport {
    pub fn set(&mut self, sid: u8, pid: u8, supported: bool) {
        self.pids.entry(sid).or_insert_with(|| Box::new([false; 256]))[pid as usize] = supported;
    }

    /// `None` when the service cannot be checked.
    pub fn get(&self, sid: u8, pid: u8) -> Option<bool> {
        self.pids.get(&sid).map(|p| p[pid as usize])
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectInfo {
    pub protocol: Protocol,
    /// e.g. key bytes, adapter firmware, line name.
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    /// e.g. `Virtual K-line`, `Serial K-line /dev/ttyUSB0`, `Adapter libOBD2 v0.1`.
    pub backend: String,
    pub protocols: Vec<Protocol>,
    pub services: Vec<Service>,
    /// Can request every libOBD2 service ([`Service::Sid`]), not only `services`.
    pub all_services: bool,
    pub ds2_raw: bool,
    /// Can read (and clear) the fault memory.
    pub dtcs: bool,
    /// A simulated ECU is behind the line.
    pub simulated: bool,
}

/// Something the UI can diagnose a car through.
///
/// Calls block until the car (or the timeout) answers; [`crate::Session`]
/// runs them on a worker thread.
pub trait DiagBackend: Send {
    fn capabilities(&self) -> Capabilities;
    fn connect(&mut self, protocol: Protocol) -> Result<ConnectInfo>;
    fn request(&mut self, service: Service) -> Result<Value>;
    /// What the connected vehicle listed in its "PIDs supported" answers.
    /// `None` when this backend cannot tell.
    fn car_support(&mut self) -> Option<CarSupport> {
        None
    }
    fn ds2_raw(&mut self, _addr: u8, _payload: &[u8]) -> Result<Vec<u8>> {
        Err(DiagError::Unsupported("DS2 raw requests".into()))
    }
    /// Reads the fault memory (stored and pending codes).
    fn read_dtcs(&mut self) -> Result<Vec<Dtc>> {
        Err(DiagError::Unsupported(NO_DTC_SUPPORT.into()))
    }
    /// Clears the fault memory (OBD2 mode $04).
    fn clear_dtcs(&mut self) -> Result<()> {
        Err(DiagError::Unsupported(NO_DTC_SUPPORT.into()))
    }
    /// How long the line may stay quiet before the ECU drops the session
    /// (ISO 9141-2 P3 max is 5 s). `None` when nothing needs keeping alive,
    /// e.g. an adapter that runs libOBD2 itself and keeps its own link up.
    fn keep_alive_period(&self) -> Option<Duration> {
        None
    }
    /// Sends a request the ECU has to answer, only to keep the session up.
    fn keep_alive(&mut self) -> Result<()> {
        Ok(())
    }
    fn disconnect(&mut self) -> Result<()>;
    /// Where to send every byte seen on the line, for the bus monitor.
    fn set_frame_tap(&mut self, tap: Option<FrameTap>);
    /// Setting this flag aborts the call in progress as soon as possible.
    fn cancel_flag(&self) -> Arc<AtomicBool>;
    /// Live controls of the simulated ECU, when there is one.
    fn sim(&self) -> Option<SimControls> {
        None
    }
}

/// Why a real ECU's fault memory can't be read yet.
pub const NO_DTC_SUPPORT: &str = "reading fault codes needs libOBD2 support (OBD2 modes $03/$04/$07, DS2 fault memory)";

#[derive(Debug, Clone, PartialEq)]
pub enum BackendConfig {
    /// In-memory K-line with libOBD2's ECU simulator on the other end.
    Virtual { echo: bool },
    /// libOBD2 in this process, on a K-line cable.
    SerialKLine { path: String, baud: u32 },
    /// An adapter that runs libOBD2 itself (STM32, ESP32, ...), over USB CDC or UART.
    Adapter { path: String, baud: u32 },
}

impl BackendConfig {
    pub fn label(&self) -> String {
        match self {
            BackendConfig::Virtual { .. } => "Virtual K-line (simulated ECU)".into(),
            BackendConfig::SerialKLine { path, .. } => format!("USB serial K-line on {path}"),
            BackendConfig::Adapter { path, .. } => format!("libOBD2 adapter on {path}"),
        }
    }
}

/// Builds the backend for a configuration. Nothing is opened until `connect`.
pub fn open(cfg: &BackendConfig) -> Result<Box<dyn DiagBackend>> {
    Ok(match cfg {
        BackendConfig::Virtual { echo } => {
            let (tester, ecu, faults) =
                virtual_duplex::pair(virtual_duplex::VirtualLineConfig { echo: *echo, ..Default::default() });
            let sim = VirtualEcu::new(ecu, faults);
            Box::new(LocalLibBackend::new(Box::new(tester), "Virtual K-line", Some(Box::new(sim))))
        }
        BackendConfig::SerialKLine { path, baud } => Box::new(LocalLibBackend::new(
            Box::new(SerialKLine::new(path.clone(), *baud)),
            &format!("K-line cable {path}"),
            None,
        )),
        BackendConfig::Adapter { path, baud } => Box::new(adapter::AdapterBackend::new(
            adapter::SerialStream::new(path.clone(), *baud),
            path,
        )),
    })
}
