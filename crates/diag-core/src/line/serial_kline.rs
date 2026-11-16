//! A USB serial K-line cable ("KKL" / FTDI / CH340 / CP210x plus a K-line
//! transceiver) on a serial port.
//!
//! Drives the line the same way as libOBD2's `ports/host_serial` port:
//!
//! | libOBD2 call                     | here                                                       |
//! |----------------------------------|------------------------------------------------------------|
//! | `send_pulse(low / high)`         | BREAK on / off: TX held low, then released to idle high     |
//! | `switch_mode(*_BEGIN / *_START)` | waits for TX to finish, line idle high                      |
//! | `switch_mode(*_END)`             | releases BREAK, drops the echo the wake-up left on RX       |
//! | `flush_rx`                       | waits for TX, lets the echo settle (`settle`), drops RX     |
//! | `recv_byte`                      | waits up to the given time for one byte                     |
//!
//! On Linux the port is put in low-latency mode. Without it FTDI adapters hold
//! received bytes for up to 16 ms and the ISO 9141 inter-byte checks fail.

use super::{LineDriver, LineMode, Rx};
use serialport::{ClearBuffer, DataBits, FlowControl, Parity, SerialPort, SerialPortType, StopBits};
use std::io::{ErrorKind, Read, Write};
use std::time::Duration;

/// How long `flush_rx` waits for the K-line echo to come back before dropping RX.
pub const DEFAULT_SETTLE: Duration = Duration::from_millis(5);
/// Longest a single write may wait for room in the OS buffer.
const TX_TIMEOUT: Duration = Duration::from_millis(100);

pub struct SerialKLine {
    path: String,
    baud: u32,
    settle: Duration,
    port: Option<Box<dyn SerialPort>>,
    break_on: bool,
    /// First I/O error since the last `take_fault`, e.g. the cable was unplugged.
    fault: Option<String>,
}

impl SerialKLine {
    pub fn new(path: impl Into<String>, baud: u32) -> Self {
        SerialKLine { path: path.into(), baud, settle: DEFAULT_SETTLE, port: None, break_on: false, fault: None }
    }

    pub fn with_settle(mut self, settle: Duration) -> Self {
        self.settle = settle;
        self
    }

    fn record(&mut self, what: &str, e: impl std::fmt::Display) {
        if self.fault.is_none() {
            self.fault = Some(format!("{}: {what} failed: {e}", self.path));
        }
        // A dead port is reopened on the next connect.
        self.port = None;
        self.break_on = false;
    }

    fn set_break(&mut self, on: bool) {
        if on == self.break_on {
            return;
        }
        let Some(p) = &mut self.port else { return };
        let r = if on { p.set_break() } else { p.clear_break() };
        match r {
            Ok(()) => self.break_on = on,
            Err(e) => self.record("break", e),
        }
    }

    /// Waits until everything written has left the UART (tcdrain).
    fn drain(&mut self) {
        if let Some(p) = &mut self.port {
            if let Err(e) = p.flush() {
                self.record("drain", e);
            }
        }
    }

    fn clear_input(&mut self) {
        if let Some(p) = &mut self.port {
            if let Err(e) = p.clear(ClearBuffer::Input) {
                self.record("flush", e);
            }
        }
    }

    fn open_port(&self) -> crate::Result<Box<dyn SerialPort>> {
        let builder = serialport::new(&self.path, self.baud)
            .data_bits(DataBits::Eight)
            .parity(Parity::None)
            .stop_bits(StopBits::One)
            .flow_control(FlowControl::None)
            .timeout(Duration::from_millis(1));
        #[cfg(target_os = "linux")]
        {
            let tty = builder.open_native().map_err(|e| open_error(&self.path, e))?;
            linux::set_low_latency(std::os::fd::AsRawFd::as_raw_fd(&tty));
            Ok(Box::new(tty))
        }
        #[cfg(not(target_os = "linux"))]
        {
            builder.open().map_err(|e| open_error(&self.path, e))
        }
    }
}

/// Turns a failed open into something a user can act on.
fn open_error(path: &str, e: serialport::Error) -> crate::DiagError {
    use serialport::ErrorKind as K;
    let msg = match e.kind() {
        K::NoDevice => format!("{path} is not there any more (cable unplugged?)"),
        K::Io(ErrorKind::PermissionDenied) => {
            format!("no permission to open {path}; add your user to the 'dialout' group and log in again")
        }
        K::Io(ErrorKind::NotFound) => format!("{path} does not exist (cable unplugged?)"),
        _ if e.to_string().contains("busy") || e.to_string().contains("Device or resource busy") => {
            format!("{path} is in use by another program")
        }
        _ => format!("cannot open {path}: {e}"),
    };
    crate::DiagError::Io(msg)
}

#[cfg(target_os = "linux")]
mod linux {
    /// `struct serial_struct` from `<linux/serial.h>`.
    #[repr(C)]
    #[derive(Default)]
    struct SerialStruct {
        kind: libc::c_int,
        line: libc::c_int,
        port: libc::c_uint,
        irq: libc::c_int,
        flags: libc::c_int,
        xmit_fifo_size: libc::c_int,
        custom_divisor: libc::c_int,
        baud_base: libc::c_int,
        close_delay: libc::c_ushort,
        io_type: libc::c_char,
        reserved_char: [libc::c_char; 1],
        hub6: libc::c_int,
        closing_wait: libc::c_ushort,
        closing_wait2: libc::c_ushort,
        iomem_base: usize,
        iomem_reg_shift: libc::c_ushort,
        port_high: libc::c_uint,
        iomap_base: libc::c_ulong,
    }

    const ASYNC_LOW_LATENCY: libc::c_int = 1 << 13;

    /// Asks the driver to hand every received byte over at once. Best effort.
    pub fn set_low_latency(fd: libc::c_int) {
        let mut s = SerialStruct::default();
        // SAFETY: TIOCGSERIAL/TIOCSSERIAL read/write exactly one serial_struct.
        unsafe {
            if libc::ioctl(fd, libc::TIOCGSERIAL as _, &mut s as *mut SerialStruct) == 0 {
                s.flags |= ASYNC_LOW_LATENCY;
                libc::ioctl(fd, libc::TIOCSSERIAL as _, &s as *const SerialStruct);
            }
        }
    }
}

impl LineDriver for SerialKLine {
    fn name(&self) -> String {
        format!("{} @ {} baud", self.path, self.baud)
    }

    fn open(&mut self) -> crate::Result<()> {
        self.fault = None;
        if self.port.is_none() {
            self.port = Some(self.open_port()?);
            self.break_on = true; // force the release below
        }
        self.set_break(false);
        if let Some(p) = &mut self.port {
            p.clear(ClearBuffer::All).map_err(|e| crate::DiagError::Io(format!("{}: {e}", self.path)))?;
        }
        match self.fault.take() {
            Some(f) => Err(crate::DiagError::Io(f)),
            None => Ok(()),
        }
    }

    fn send_byte(&mut self, byte: u8) {
        let Some(p) = &mut self.port else { return };
        let _ = p.set_timeout(TX_TIMEOUT);
        let r = p.write_all(&[byte]).and_then(|_| p.flush());
        let _ = p.set_timeout(Duration::from_millis(1));
        if let Err(e) = r {
            self.record("write", e);
        }
    }

    fn recv_byte(&mut self, max_wait: Duration) -> Rx {
        let Some(p) = &mut self.port else {
            std::thread::sleep(max_wait);
            return Rx::Empty;
        };
        let _ = p.set_timeout(max_wait.max(Duration::from_micros(500)));
        let mut b = [0u8; 1];
        match p.read(&mut b) {
            Ok(1) => Rx::Byte(b[0]),
            Ok(_) => Rx::Empty,
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                Rx::Empty
            }
            Err(e) => {
                self.record("read", e);
                Rx::Empty
            }
        }
    }

    fn flush_rx(&mut self) {
        self.drain();
        std::thread::sleep(self.settle);
        self.clear_input();
    }

    fn send_pulse(&mut self, level: bool) {
        self.set_break(!level);
    }

    fn switch_mode(&mut self, mode: LineMode) {
        match mode {
            LineMode::FastInitBegin | LineMode::BitBangBegin => {
                self.drain();
                self.set_break(false);
            }
            LineMode::FastInitEnd | LineMode::BitBangEnd => {
                self.set_break(false);
                self.clear_input();
            }
            LineMode::Other(_) => {}
        }
    }

    fn take_fault(&mut self) -> Option<String> {
        self.fault.take()
    }

    fn close(&mut self) {
        if let Some(p) = &mut self.port {
            let _ = p.clear_break();
        }
        self.port = None;
        self.break_on = false;
    }
}

/// What kind of thing sits behind a serial port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortKind {
    /// USB-to-UART chip, typical of K-line cables.
    UsbSerial,
    /// USB CDC-ACM device, typical of an MCU (STM32, ESP32-S3) running the bridge firmware.
    UsbCdc,
    Other,
}

/// A serial port as offered in the port picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortInfo {
    pub path: String,
    pub kind: PortKind,
    pub vid_pid: Option<(u16, u16)>,
    /// Chip or product name, e.g. "FTDI FT232R" or the USB product string.
    pub description: String,
    pub serial_number: Option<String>,
}

impl PortInfo {
    /// One line for a combo box, e.g. `/dev/ttyUSB0 · Silicon Labs CP210x (10c4:ea60)`.
    pub fn label(&self) -> String {
        let mut s = self.path.clone();
        if !self.description.is_empty() {
            s.push_str(" · ");
            s.push_str(&self.description);
        }
        if let Some((v, p)) = self.vid_pid {
            s.push_str(&format!(" ({v:04x}:{p:04x})"));
        }
        s
    }

    /// Whether this looks like a libOBD2 adapter rather than a plain cable.
    pub fn looks_like_adapter(&self) -> bool {
        self.kind == PortKind::UsbCdc
    }

    /// Hints about this port: access rights, FTDI latency timer.
    pub fn notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        if !can_open_rw(&self.path) {
            notes.push(format!(
                "No permission to open {}. Add your user to the 'dialout' group and log in again.",
                self.path
            ));
        }
        if let Some(ms) = latency_timer_ms(&self.path).filter(|ms| *ms > 2) {
            notes.push(format!(
                "Latency timer is {ms} ms; the app asks for low-latency mode, but if K-line timing fails run: \
                 echo 1 | sudo tee /sys/bus/usb-serial/devices/{}/latency_timer",
                device_name(&self.path)
            ));
        }
        notes
    }
}

fn device_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// FTDI's per-port latency timer (ms), from sysfs. `None` on other chips/OSes.
fn latency_timer_ms(path: &str) -> Option<u32> {
    let p = format!("/sys/bus/usb-serial/devices/{}/latency_timer", device_name(path));
    std::fs::read_to_string(p).ok()?.trim().parse().ok()
}

#[cfg(unix)]
fn can_open_rw(path: &str) -> bool {
    let Ok(c) = std::ffi::CString::new(path) else { return false };
    // SAFETY: c is a valid NUL-terminated string.
    unsafe { libc::access(c.as_ptr(), libc::R_OK | libc::W_OK) == 0 }
}

#[cfg(not(unix))]
fn can_open_rw(_path: &str) -> bool {
    true
}

/// Known USB-to-UART chips used in K-line cables.
fn chip_name(vid: u16, pid: u16) -> Option<&'static str> {
    Some(match (vid, pid) {
        (0x0403, 0x6001) => "FTDI FT232R",
        (0x0403, 0x6015) => "FTDI FT231X",
        (0x0403, 0x6010) => "FTDI FT2232",
        (0x0403, _) => "FTDI",
        (0x10c4, 0xea60) => "Silicon Labs CP210x",
        (0x1a86, 0x7523) | (0x1a86, 0x5523) => "WCH CH340",
        (0x1a86, 0x55d4) => "WCH CH9102",
        (0x067b, 0x2303) => "Prolific PL2303",
        (0x0483, 0x5740) => "STM32 virtual COM port",
        (0x303a, _) => "Espressif USB",
        _ => return None,
    })
}

/// Serial ports worth offering in a picker, USB devices first.
pub fn list_ports() -> Vec<PortInfo> {
    let mut ports: Vec<PortInfo> = serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .map(|p| match p.port_type {
            SerialPortType::UsbPort(u) => {
                let product = u.product.clone().unwrap_or_default();
                let cdc = device_name(&p.port_name).starts_with("ttyACM")
                    || p.port_name.contains("usbmodem")
                    || u.vid == 0x0483
                    || u.vid == 0x303a;
                let description = match chip_name(u.vid, u.pid) {
                    Some(chip) if !product.is_empty() && !product.contains(chip) && cdc => {
                        format!("{product} ({chip})")
                    }
                    Some(chip) => chip.to_string(),
                    None if !product.is_empty() => product,
                    None => u.manufacturer.clone().unwrap_or_else(|| "USB serial".into()),
                };
                PortInfo {
                    path: p.port_name,
                    kind: if cdc { PortKind::UsbCdc } else { PortKind::UsbSerial },
                    vid_pid: Some((u.vid, u.pid)),
                    description,
                    serial_number: u.serial_number,
                }
            }
            _ => PortInfo {
                path: p.port_name,
                kind: PortKind::Other,
                vid_pid: None,
                description: String::new(),
                serial_number: None,
            },
        })
        .collect();

    // Device nodes the enumerator missed (e.g. no sysfs info yet right after plug-in).
    if let Ok(dir) = std::fs::read_dir("/dev") {
        for e in dir.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let usb = name.starts_with("ttyUSB") || name.starts_with("tty.usb");
            let cdc = name.starts_with("ttyACM") || name.starts_with("tty.usbmodem");
            if usb || cdc {
                let path = format!("/dev/{name}");
                if !ports.iter().any(|p| p.path == path) {
                    ports.push(PortInfo {
                        path,
                        kind: if cdc { PortKind::UsbCdc } else { PortKind::UsbSerial },
                        vid_pid: None,
                        description: "USB serial".into(),
                        serial_number: None,
                    });
                }
            }
        }
    }
    // Linux registers 32 legacy ttyS* placeholders; keep only those with a real UART behind them.
    ports.retain(|p| p.kind != PortKind::Other || !is_placeholder_uart(&p.path));
    // macOS lists every device twice (tty.* and cu.*); keep cu.*, which does not wait for DCD.
    let cu: Vec<String> = ports.iter().filter(|p| p.path.contains("/cu.")).map(|p| p.path.clone()).collect();
    ports.retain(|p| !(p.path.contains("/tty.") && cu.contains(&p.path.replace("/tty.", "/cu."))));

    let rank = |p: &PortInfo| match p.kind {
        PortKind::UsbSerial => 0,
        PortKind::UsbCdc => 1,
        PortKind::Other => 2,
    };
    ports.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| natural(&a.path).cmp(&natural(&b.path))));
    ports
}

/// A ttyS* the kernel reports with no UART behind it (`type` 0 = PORT_UNKNOWN).
fn is_placeholder_uart(path: &str) -> bool {
    std::fs::read_to_string(format!("/sys/class/tty/{}/type", device_name(path))).is_ok_and(|t| t.trim() == "0")
}

/// Sort key so ttyUSB2 comes before ttyUSB10.
fn natural(path: &str) -> (String, u64) {
    let digits = path.len() - path.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let (head, tail) = path.split_at(path.len() - digits);
    (head.to_string(), tail.parse().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_kinds() {
        let p = PortInfo {
            path: "/dev/ttyUSB0".into(),
            kind: PortKind::UsbSerial,
            vid_pid: Some((0x10c4, 0xea60)),
            description: chip_name(0x10c4, 0xea60).unwrap().into(),
            serial_number: None,
        };
        assert_eq!(p.label(), "/dev/ttyUSB0 · Silicon Labs CP210x (10c4:ea60)");
        assert!(!p.looks_like_adapter());
    }

    #[test]
    fn natural_order() {
        let mut v = ["/dev/ttyUSB10", "/dev/ttyUSB2", "/dev/ttyUSB0"];
        v.sort_by_key(|p| natural(p));
        assert_eq!(v, ["/dev/ttyUSB0", "/dev/ttyUSB2", "/dev/ttyUSB10"]);
    }

    #[test]
    fn missing_port_gives_a_readable_error() {
        let mut d = SerialKLine::new("/dev/ttyDOESNOTEXIST", 10_400);
        let e = d.open().unwrap_err().to_string();
        assert!(e.contains("does not exist") || e.contains("not there"), "{e}");
    }

    #[test]
    fn listing_does_not_panic() {
        for p in list_ports() {
            let _ = (p.label(), p.notes());
        }
    }
}
