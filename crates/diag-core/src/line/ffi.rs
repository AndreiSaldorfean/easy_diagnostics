//! Trampolines from libOBD2's C op tables to a [`LineDriver`], plus a host
//! timer. One [`Link`] is one libOBD2 context (tester or simulated ECU).

use super::{Dir, FrameTap, LineDriver, LineMode, Rx, RxError, TapEvent};
use libobd2_sys as sys;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Longest a single `recv_byte` call blocks; keeps cancellation responsive.
const RECV_SLICE: Duration = Duration::from_millis(2);
/// Granularity of cancellable delays.
const DELAY_SLICE: Duration = Duration::from_millis(10);

/// What the C callbacks operate on. Lives in its own box so the callbacks
/// never alias the C structs that point at it.
struct LinkIo {
    driver: Box<dyn LineDriver>,
    deadline: Option<Instant>,
    epoch: Instant,
    cancel: Arc<AtomicBool>,
    tap: Arc<Mutex<Option<FrameTap>>>,
    /// Why `driver.open()` last failed; libOBD2 only sees `false`.
    open_error: Option<String>,
}

impl LinkIo {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn emit(&self, dir: Dir, byte: u8, error: Option<RxError>) {
        let tap = self.tap.lock().unwrap().clone();
        if let Some(tap) = tap {
            tap(TapEvent { at: self.epoch.elapsed(), dir, byte, error });
        }
    }
}

/// The C side of one link: op tables, data link, protocol and app contexts.
struct LinkC {
    uart_ops: sys::obd_uart_ops_t,
    tmr_ops: sys::obd_timing_ops_t,
    proto: sys::iso9141_ctx_t,
    dl: sys::dataLink_if_t,
    ctx: sys::obd_ctx_t,
}

/// Which side of the line this link plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Tester,
    Ecu,
}

/// A libOBD2 context wired to a [`LineDriver`].
pub struct Link {
    io: Box<LinkIo>,
    c: Box<LinkC>,
    pub tap: Arc<Mutex<Option<FrameTap>>>,
}

// SAFETY: the raw pointers inside `LinkC` only point into this `Link`'s own
// boxes, and a `Link` is used by one thread at a time (`&mut self` methods).
unsafe impl Send for Link {}

impl Link {
    pub fn new(driver: Box<dyn LineDriver>, cancel: Arc<AtomicBool>, role: Role) -> Self {
        let tap = Arc::new(Mutex::new(None));
        let mut io = Box::new(LinkIo {
            driver,
            deadline: None,
            epoch: Instant::now(),
            cancel,
            tap: tap.clone(),
            open_error: None,
        });

        let mut c = Box::new(LinkC {
            uart_ops: sys::obd_uart_ops_t {
                init: Some(uart_init),
                recv_byte: Some(uart_recv_byte),
                flush_rx: Some(uart_flush_rx),
                send_byte: Some(uart_send_byte),
                send_pulse: Some(uart_send_pulse),
                switch_mode: Some(uart_switch_mode),
            },
            tmr_ops: sys::obd_timing_ops_t {
                timer_init: Some(tmr_init),
                get_time_ms: Some(tmr_get_time_ms),
                delay_ms: Some(tmr_delay_ms),
                start_timeout: Some(tmr_start_timeout),
                stop_timeout: Some(tmr_stop_timeout),
                is_timeout_expired: Some(tmr_is_timeout_expired),
            },
            proto: Default::default(),
            dl: Default::default(),
            ctx: Default::default(),
        });

        let io_ptr = (&mut *io) as *mut LinkIo as *mut c_void;
        c.dl.pUartOps = &mut c.uart_ops;
        c.dl.pTransportHandle = io_ptr;
        c.dl.pTimingOps = &mut c.tmr_ops;
        c.dl.pTimingHandle = io_ptr;
        c.dl.pProtocolCtx = (&mut c.proto) as *mut _ as *mut c_void;
        c.dl.connect = Some(match role {
            Role::Tester => sys::ISO9141_Connect,
            Role::Ecu => sys::ECU_ISO9141_Connect,
        });
        c.ctx.pDataLink = &mut c.dl;
        c.ctx.connectionStatus = false;

        Link { io, c, tap }
    }

    /// The libOBD2 app context, for `LibOBD2_*` / `ECU_*` calls.
    pub fn ctx(&mut self) -> *mut sys::obd_ctx_t {
        &mut self.c.ctx
    }

    pub fn driver_name(&self) -> String {
        self.io.driver.name()
    }

    pub fn close_driver(&mut self) {
        self.io.driver.close();
    }

    /// Why the line failed underneath libOBD2, if it did (open error or I/O fault).
    pub fn take_fault(&mut self) -> Option<String> {
        self.io.open_error.take().or_else(|| self.io.driver.take_fault())
    }

    pub fn is_cancelled(&self) -> bool {
        self.io.cancelled()
    }
}

/// # Safety
/// `h` must be the `LinkIo` pointer installed by [`Link::new`].
unsafe fn io<'a>(h: *mut c_void) -> &'a mut LinkIo {
    &mut *(h as *mut LinkIo)
}

unsafe extern "C" fn uart_init(h: *mut c_void) -> bool {
    let io = io(h);
    match io.driver.open() {
        Ok(()) => {
            io.open_error = None;
            true
        }
        Err(e) => {
            io.open_error = Some(e.to_string());
            false
        }
    }
}

unsafe extern "C" fn uart_recv_byte(h: *mut c_void, buf: *mut u8) -> sys::obd_uart_rx_status_t {
    use sys::obd_uart_rx_status_t as S;
    let io = io(h);
    let wait = if io.cancelled() {
        Duration::ZERO
    } else {
        io.deadline
            .map(|d| d.saturating_duration_since(Instant::now()))
            .unwrap_or(RECV_SLICE)
            .min(RECV_SLICE)
    };
    match io.driver.recv_byte(wait) {
        Rx::Empty => S::OBD_UART_RX_NO_DATA,
        Rx::Byte(b) => {
            *buf = b;
            io.emit(Dir::Rx, b, None);
            S::OBD_UART_RX_OK
        }
        Rx::Error(b, e) => {
            *buf = b;
            io.emit(Dir::Rx, b, Some(e));
            match e {
                RxError::Parity => S::OBD_UART_RX_PARITY_ERR,
                RxError::Framing => S::OBD_UART_RX_FRAMING_ERR,
                RxError::Overrun => S::OBD_UART_RX_OVERRUN_ERR,
                RxError::Noise => S::OBD_UART_RX_NOISE_ERR,
            }
        }
    }
}

unsafe extern "C" fn uart_flush_rx(h: *mut c_void) {
    io(h).driver.flush_rx();
}

unsafe extern "C" fn uart_send_byte(h: *mut c_void, data: u8) {
    let io = io(h);
    io.driver.send_byte(data);
    io.emit(Dir::Tx, data, None);
}

unsafe extern "C" fn uart_send_pulse(h: *mut c_void, pulse: bool) {
    let io = io(h);
    io.driver.send_pulse(pulse);
    io.emit(Dir::Pulse, pulse as u8, None);
}

unsafe extern "C" fn uart_switch_mode(h: *mut c_void, mode: u8) {
    io(h).driver.switch_mode(LineMode::from(mode));
}

unsafe extern "C" fn tmr_init(_h: *mut c_void) -> sys::obd_tmr_status_t {
    sys::obd_tmr_status_t::OBD_TMR_OK
}

unsafe extern "C" fn tmr_get_time_ms(h: *mut c_void) -> u32 {
    io(h).epoch.elapsed().as_millis() as u32
}

unsafe extern "C" fn tmr_delay_ms(h: *mut c_void, ms: u32) {
    let io = io(h);
    let end = Instant::now() + Duration::from_millis(ms as u64);
    loop {
        if io.cancelled() {
            return;
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        std::thread::sleep(left.min(DELAY_SLICE));
    }
}

unsafe extern "C" fn tmr_start_timeout(
    h: *mut c_void,
    ms: u32,
    _cb: sys::timing_callback_t,
    _user: *mut c_void,
) -> sys::obd_tmr_status_t {
    io(h).deadline = Some(Instant::now() + Duration::from_millis(ms as u64));
    sys::obd_tmr_status_t::OBD_TMR_OK
}

unsafe extern "C" fn tmr_stop_timeout(h: *mut c_void) -> sys::obd_tmr_status_t {
    io(h).deadline = None;
    sys::obd_tmr_status_t::OBD_TMR_OK
}

unsafe extern "C" fn tmr_is_timeout_expired(h: *mut c_void) -> bool {
    let io = io(h);
    io.cancelled() || io.deadline.is_some_and(|d| Instant::now() >= d)
}
