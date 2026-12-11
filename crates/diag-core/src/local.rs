//! libOBD2 running in this process, on any [`LineDriver`].

use crate::backend::{Capabilities, CarSupport, ConnectInfo, DiagBackend, Protocol, Service, Value};
use crate::line::ffi::{Link, Role};
use crate::line::{FrameTap, LineDriver};
use crate::sim::SimControls;
use crate::dtc::{Dtc, DtcStatus};
use crate::{DiagError, ObdStatus, Result};
use libobd2_sys as sys;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Response buffer for `LibOBD2_RequestService` (VIN/CALID are the longest at ~32 bytes).
const RESPONSE_CAP: usize = 128;

/// Keep-alive after this much silence: under the 5 s P3 max with room for a
/// request that is already slow.
const KEEP_ALIVE_AFTER: Duration = Duration::from_secs(4);

/// Something on the far end of the line that has to follow the tester's
/// connection, like a simulated ECU.
pub trait LinePeer: Send {
    /// Called right before the tester connects with `protocol`.
    fn start(&mut self, protocol: Protocol);
    fn stop(&mut self);
    fn controls(&self) -> Option<SimControls> {
        None
    }
}

pub struct LocalLibBackend {
    link: Link,
    label: String,
    cancel: Arc<AtomicBool>,
    peer: Option<Box<dyn LinePeer>>,
    connected: Option<Protocol>,
}

impl LocalLibBackend {
    pub fn new(driver: Box<dyn LineDriver>, label: &str, peer: Option<Box<dyn LinePeer>>) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        LocalLibBackend {
            link: Link::new(driver, cancel.clone(), Role::Tester),
            label: label.to_string(),
            cancel,
            peer,
            connected: None,
        }
    }

    fn check_cancel(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(DiagError::Cancelled)
        } else {
            Ok(())
        }
    }

    /// Turns a libOBD2 status into a result. When the line itself broke (port
    /// gone, permission denied) that is the real cause, and the session is over.
    fn finish(&mut self, status: ObdStatus) -> Result<()> {
        self.check_cancel()?;
        let fault = self.link.take_fault();
        match (status.into_result(), fault) {
            (Ok(()), None) => Ok(()),
            (_, Some(fault)) => {
                self.connected = None;
                Err(DiagError::Io(fault))
            }
            (Err(e), None) => Err(e),
        }
    }
}

impl LocalLibBackend {
    /// Runs one libOBD2 service and returns the value it wrote, undecoded.
    fn request_raw(&mut self, sid: u32) -> Result<Vec<u8>> {
        if self.connected.is_none() {
            return Err(DiagError::NotConnected);
        }
        let mut buf = [0u8; RESPONSE_CAP];
        let mut len: usize = 0;
        // SAFETY: buf holds more than any decoded libOBD2 response (128 bytes).
        let status = ObdStatus::from(unsafe { sys::LibOBD2_RequestService(self.link.ctx(), sid, buf.as_mut_ptr(), &mut len) });
        self.finish(status)?;
        Ok(buf[..len.min(RESPONSE_CAP)].to_vec())
    }
}

impl DiagBackend for LocalLibBackend {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            backend: format!("{} · {}", self.label, self.link.driver_name()),
            protocols: vec![Protocol::Iso9141],
            services: Service::ALL.to_vec(),
            all_services: true,
            ds2_raw: false,
            dtcs: true,
            simulated: self.peer.is_some(),
        }
    }

    fn connect(&mut self, protocol: Protocol) -> Result<ConnectInfo> {
        self.cancel.store(false, Ordering::Relaxed);
        self.connected = None;
        if protocol != Protocol::Iso9141 {
            return Err(DiagError::Unsupported(format!("{protocol} on this backend (coming soon)")));
        }
        if let Some(peer) = &mut self.peer {
            peer.start(protocol);
        }

        // SAFETY: ctx points into `self.link`, which outlives the call.
        let status = ObdStatus::from(unsafe { sys::LibOBD2_Init(self.link.ctx()) });
        self.finish(status)?;

        self.connected = Some(protocol);
        Ok(ConnectInfo { protocol, detail: "5-baud init OK, key bytes 08 08".into() })
    }

    fn request(&mut self, service: Service) -> Result<Value> {
        let raw = self.request_raw(service.sid())?;
        service.decode(&raw)
    }

    fn car_support(&mut self) -> Option<CarSupport> {
        self.connected?;
        let mut cs = CarSupport::default();
        for sid in [0x01u8, 0x02, 0x05, 0x06, 0x08, 0x09] {
            for pid in 0..=255u8 {
                // SAFETY: reads the bitmaps LibOBD2_Init stored; no I/O.
                let yes = unsafe { sys::LibOBD2_IsPidSupportedByEcu(sid, pid) };
                cs.set(sid, pid, yes);
            }
        }
        Some(cs)
    }

    fn keep_alive_period(&self) -> Option<Duration> {
        Some(KEEP_ALIVE_AFTER)
    }

    // "PIDs supported $01-$20" is the one request every OBD2 ECU must answer.
    fn keep_alive(&mut self) -> Result<()> {
        self.request_raw(sys::libobd2_sid_t::OBD_GET_PIDS_SUPPORTED_01_20).map(|_| ())
    }

    // The simulated ECU keeps its fault memory on the Rust side (the Simulator
    // page edits it), so it is read directly; a real ECU goes through libOBD2.
    fn read_dtcs(&mut self) -> Result<Vec<Dtc>> {
        if self.connected.is_none() {
            return Err(DiagError::NotConnected);
        }
        if let Some(sim) = self.sim() {
            return if sim.get().online {
                Ok(sim.get().dtcs)
            } else {
                Err(DiagError::Obd(ObdStatus { response: sys::status::ERR_COMM_P2_TIMEOUT_MAX_TESTER_ECU, timeout: 0 }))
            };
        }
        use sys::libobd2_sid_t as s;
        let mut out = Vec::new();
        for (sid, status) in [
            (s::OBD_GET_STORED_DTCS, DtcStatus::Stored),
            (s::OBD_GET_PENDING_DTCS, DtcStatus::Pending),
            (s::OBD_GET_PERMANENT_DTCS, DtcStatus::Permanent),
        ] {
            match self.request_raw(sid) {
                Ok(raw) => out.extend(
                    raw.chunks_exact(2)
                        .map(|c| u16::from_ne_bytes([c[0], c[1]]))
                        .filter(|w| *w != 0)
                        .map(|w| Dtc::from_obd_bytes((w >> 8) as u8, w as u8, status)),
                ),
                // Pending and permanent codes are optional: an ECU without them stays silent.
                Err(e) if status != DtcStatus::Stored && !matches!(e, DiagError::Io(_) | DiagError::Cancelled) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    fn clear_dtcs(&mut self) -> Result<()> {
        if self.connected.is_none() {
            return Err(DiagError::NotConnected);
        }
        if let Some(sim) = self.sim() {
            sim.update(|s| s.dtcs.clear());
            return Ok(());
        }
        self.request_raw(sys::libobd2_sid_t::OBD_CLEAR_DTCS).map(|_| ())
    }

    fn disconnect(&mut self) -> Result<()> {
        self.connected = None;
        if let Some(peer) = &mut self.peer {
            peer.stop();
        }
        self.link.close_driver();
        self.cancel.store(false, Ordering::Relaxed);
        Ok(())
    }

    fn set_frame_tap(&mut self, tap: Option<FrameTap>) {
        *self.link.tap.lock().unwrap() = tap;
    }

    fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    fn sim(&self) -> Option<SimControls> {
        self.peer.as_ref().and_then(|p| p.controls())
    }
}

impl Drop for LocalLibBackend {
    fn drop(&mut self) {
        let _ = self.disconnect();
    }
}
