//! Port-agnostic diagnostics core.
//!
//! The UI only ever sees [`session::Session`], which drives a
//! [`backend::DiagBackend`]. How bytes reach a car is the backend's business:
//!
//! * [`local::LocalLibBackend`] runs libOBD2 in this process on top of any
//!   [`line::LineDriver`] (the virtual K-line, a serial K-line cable, ...).
//! * [`adapter::AdapterBackend`] talks to an adapter (STM32, ESP32, ...) that
//!   runs libOBD2 itself, over the [`bridge`] protocol.

pub mod adapter;
pub mod backend;
pub mod bridge;
pub mod dtc;
pub mod error;
pub mod line;
pub mod local;
pub mod obd;
pub mod session;
pub mod sim;

pub use backend::{BackendConfig, Capabilities, CarSupport, ConnectInfo, DiagBackend, Protocol, Service, Value};
pub use dtc::{Dtc, DtcStatus};
pub use error::{DiagError, ObdStatus, Result};
pub use session::{ConnState, Event, Session};
