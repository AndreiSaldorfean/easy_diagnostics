//! libOBD2 running in this process, on any [`LineDriver`].

use crate::backend::{Capabilities, ConnectInfo, DiagBackend, Protocol, Service, Value};
use crate::line::ffi::{Link, Role};
use crate::line::{FrameTap, LineDriver};
use crate::sim::SimControls;
use crate::dtc::Dtc;
use crate::{DiagError, ObdStatus, Result};
use libobd2_sys as sys;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Response buffer for `LibOBD2_RequestService` (VIN/CALID are the longest at ~32 bytes).
const RESPONSE_CAP: usize = 128;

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

impl DiagBackend for LocalLibBackend {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            backend: format!("{} · {}", self.label, self.link.driver_name()),
            protocols: vec![Protocol::Iso9141],
            services: Service::ALL.to_vec(),
            ds2_raw: false,
            dtcs: self.sim().is_some(),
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
        if self.connected.is_none() {
            return Err(DiagError::NotConnected);
        }
        let mut buf = [0u8; RESPONSE_CAP];
        let mut len: usize = 0;
        // SAFETY: buf holds more than any decoded libOBD2 response.
        let status = ObdStatus::from(unsafe {
            sys::LibOBD2_RequestService(self.link.ctx(), service.sid(), buf.as_mut_ptr(), &mut len)
        });
        self.finish(status)?;
        service.decode(&buf[..len.min(RESPONSE_CAP)])
    }

    // libOBD2 cannot read the fault memory yet (no mode $03/$04/$07), so these
    // only work against the simulated ECU, whose fault memory is read directly,
    // without bus traffic. Real ECUs go through libOBD2 once it supports them.
    fn read_dtcs(&mut self) -> Result<Vec<Dtc>> {
        if self.connected.is_none() {
            return Err(DiagError::NotConnected);
        }
        match self.sim() {
            Some(sim) if sim.get().online => Ok(sim.get().dtcs),
            Some(_) => Err(DiagError::Obd(ObdStatus {
                response: sys::status::ERR_COMM_P2_TIMEOUT_MAX_TESTER_ECU,
                timeout: 0,
            })),
            None => Err(DiagError::Unsupported(crate::backend::NO_DTC_SUPPORT.into())),
        }
    }

    fn clear_dtcs(&mut self) -> Result<()> {
        if self.connected.is_none() {
            return Err(DiagError::NotConnected);
        }
        match self.sim() {
            Some(sim) => {
                sim.update(|s| s.dtcs.clear());
                Ok(())
            }
            None => Err(DiagError::Unsupported(crate::backend::NO_DTC_SUPPORT.into())),
        }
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
