//! The one interface the UI drives, whatever is underneath.

use crate::dtc::Dtc;
use crate::line::{serial_kline::SerialKLine, virtual_duplex, FrameTap};
use crate::sim::{SimControls, VirtualEcu};
use crate::{adapter, local::LocalLibBackend, DiagError, Result};
use std::fmt;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Service {
    Vin,
    CalId,
    CoolantTemp,
}

impl Service {
    pub const ALL: [Service; 3] = [Service::Vin, Service::CalId, Service::CoolantTemp];

    pub fn label(&self) -> &'static str {
        match self {
            Service::Vin => "VIN",
            Service::CalId => "Calibration ID",
            Service::CoolantTemp => "Coolant temperature",
        }
    }

    /// True for values that change while driving and are worth polling.
    pub fn is_live(&self) -> bool {
        matches!(self, Service::CoolantTemp)
    }

    /// libOBD2 `libobd2_sid_t` value; also the id used by the bridge protocol.
    pub fn sid(&self) -> u32 {
        use libobd2_sys::libobd2_sid_t as s;
        match self {
            Service::Vin => s::OBD_GET_VIN,
            Service::CalId => s::OBD_GET_CALID,
            Service::CoolantTemp => s::OBD_GET_COOLANT_TEMP,
        }
    }

    pub fn from_sid(sid: u32) -> Option<Self> {
        Service::ALL.into_iter().find(|s| s.sid() == sid)
    }

    /// Turns libOBD2's decoded response bytes into a value. Shared by every
    /// backend, so an adapter only has to forward the bytes.
    pub fn decode(&self, raw: &[u8]) -> Result<Value> {
        match self {
            Service::Vin | Service::CalId => Ok(Value::Text(
                raw.iter().filter(|b| b.is_ascii_graphic()).map(|&b| b as char).collect(),
            )),
            Service::CoolantTemp => {
                let a = *raw.first().ok_or_else(|| DiagError::Protocol("empty response".into()))?;
                // libOBD2 returns (A - 40) as a byte; anything above 215 wrapped below zero.
                let c = if a > 215 { a as f64 - 256.0 } else { a as f64 };
                Ok(Value::Number { value: c, unit: "°C" })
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
            Value::Number { value, unit } => write!(f, "{value:.0} {unit}"),
        }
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
