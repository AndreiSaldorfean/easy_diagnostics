//! Line drivers: what libOBD2 needs from "a K-line", independent of where it is.
//!
//! libOBD2 ports pick their UART and timer at compile time. On the host we
//! give the library one set of trampoline ops instead ([`ffi`]) and route them
//! to whichever [`LineDriver`] the user picked at run time.

pub(crate) mod ffi;
pub mod serial_kline;
pub mod virtual_duplex;

use std::sync::Arc;
use std::time::Duration;

/// Receive error reported together with a byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RxError {
    Parity,
    Framing,
    Overrun,
    Noise,
}

/// Result of polling the line for one byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rx {
    Byte(u8),
    /// A byte arrived but the receiver flagged it.
    Error(u8, RxError),
    Empty,
}

/// `switch_mode` argument from `include/uart_if.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineMode {
    FastInitBegin,
    FastInitEnd,
    BitBangBegin,
    BitBangEnd,
    Other(u8),
}

impl From<u8> for LineMode {
    fn from(m: u8) -> Self {
        match m {
            1 => LineMode::FastInitBegin,
            2 => LineMode::FastInitEnd,
            3 => LineMode::BitBangBegin,
            4 => LineMode::BitBangEnd,
            m => LineMode::Other(m),
        }
    }
}

/// A physical (or simulated) diagnostic line.
///
/// Calls come from the one thread that runs libOBD2 on this line; a driver
/// never sees two calls at once.
pub trait LineDriver: Send {
    /// Short name shown in the UI, e.g. `virtual` or `/dev/ttyUSB0`.
    fn name(&self) -> String;
    /// Opens or resets the line. Called by libOBD2 on every connect.
    fn open(&mut self) -> crate::Result<()> {
        Ok(())
    }
    fn send_byte(&mut self, byte: u8);
    /// Returns a byte if one is available within `max_wait`, `Rx::Empty` otherwise.
    fn recv_byte(&mut self, max_wait: Duration) -> Rx;
    /// Drops pending received bytes (the K-line echo).
    fn flush_rx(&mut self);
    /// Drives the line directly (5-baud init): `true` = high/idle.
    fn send_pulse(&mut self, level: bool);
    fn switch_mode(&mut self, mode: LineMode);
    /// The I/O error that broke the line since the last call, if any (e.g. the
    /// USB cable was unplugged). libOBD2 only sees "no data", so the backend
    /// asks here to explain a failure.
    fn take_fault(&mut self) -> Option<String> {
        None
    }
    /// Releases the line after a disconnect; the next `open` reacquires it.
    fn close(&mut self) {}
}

/// Direction of a byte seen on the line, from the tester's point of view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Tx,
    Rx,
    /// A bit-banged level change; `byte` is 0 or 1.
    Pulse,
}

/// One byte on the line, as recorded for the bus monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TapEvent {
    /// Time since the link was created.
    pub at: Duration,
    pub dir: Dir,
    pub byte: u8,
    pub error: Option<RxError>,
}

/// Bus-monitor sink. Called on the libOBD2 thread, so keep it cheap.
pub type FrameTap = Arc<dyn Fn(TapEvent) + Send + Sync>;
