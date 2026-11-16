//! An in-memory K-line with two ends, in real time.
//!
//! Each byte becomes visible at the other end one byte time (10 bits at the
//! configured baud) after the line is free, like a real UART. Bit-banged
//! 5-baud pulses are put back together into one byte, which the other end sees
//! when the stop bit ends (`switch_mode(BitBangEnd)`).

use super::{LineDriver, LineMode, Rx, RxError};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub const TESTER: usize = 0;
pub const ECU: usize = 1;

#[derive(Debug, Clone)]
pub struct VirtualLineConfig {
    pub baud: u32,
    /// Mirror every sent byte back to the sender, like a real K-line.
    pub echo: bool,
}

impl Default for VirtualLineConfig {
    fn default() -> Self {
        VirtualLineConfig { baud: 10_400, echo: false }
    }
}

/// Faults injected into bytes travelling to the tester. Percentages, 0..=100.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Faults {
    /// Flip a random bit.
    pub corrupt_pct: f32,
    /// Lose the byte.
    pub drop_pct: f32,
    /// Deliver the byte with a parity error.
    pub parity_pct: f32,
}

/// Changes the faults of a running line.
#[derive(Clone)]
pub struct FaultControl(Arc<Shared>);

impl FaultControl {
    pub fn set(&self, faults: Faults) {
        *self.0.faults.lock().unwrap() = faults;
    }
    pub fn get(&self) -> Faults {
        *self.0.faults.lock().unwrap()
    }
}

struct Item {
    visible_at: Instant,
    byte: u8,
    error: Option<RxError>,
    echo: bool,
}

struct State {
    /// `rx[side]`: bytes on their way to `side`.
    rx: [VecDeque<Item>; 2],
    /// When the line towards `side` is free again.
    busy_until: [Instant; 2],
}

struct Shared {
    state: Mutex<State>,
    cv: Condvar,
    faults: Mutex<Faults>,
    byte_time: Duration,
    echo: bool,
}

/// Creates a line; returns the tester end, the ECU end and its fault control.
pub fn pair(cfg: VirtualLineConfig) -> (VirtualEndpoint, VirtualEndpoint, FaultControl) {
    let now = Instant::now();
    let shared = Arc::new(Shared {
        state: Mutex::new(State { rx: [VecDeque::new(), VecDeque::new()], busy_until: [now, now] }),
        cv: Condvar::new(),
        faults: Mutex::new(Faults::default()),
        byte_time: Duration::from_nanos(10 * 1_000_000_000 / cfg.baud.max(1) as u64),
        echo: cfg.echo,
    });
    (
        VirtualEndpoint::new(TESTER, shared.clone()),
        VirtualEndpoint::new(ECU, shared.clone()),
        FaultControl(shared),
    )
}

/// One end of the virtual line. Cloning gives another handle to the same end.
pub struct VirtualEndpoint {
    side: usize,
    shared: Arc<Shared>,
    bitbang: Option<Vec<bool>>,
    rng: fastrand::Rng,
}

impl Clone for VirtualEndpoint {
    fn clone(&self) -> Self {
        VirtualEndpoint::new(self.side, self.shared.clone())
    }
}

impl VirtualEndpoint {
    fn new(side: usize, shared: Arc<Shared>) -> Self {
        VirtualEndpoint { side, shared, bitbang: None, rng: fastrand::Rng::new() }
    }

    fn peer(&self) -> usize {
        1 - self.side
    }

    /// Drops everything still on its way to this end.
    pub fn clear(&self) {
        self.shared.state.lock().unwrap().rx[self.side].clear();
    }

    fn push(&mut self, to: usize, byte: u8, echo: bool, immediate: bool) -> Instant {
        let mut error = None;
        let mut byte = byte;
        if to == TESTER && !echo {
            let f = *self.shared.faults.lock().unwrap();
            if self.rng.f32() * 100.0 < f.drop_pct {
                return Instant::now();
            }
            if self.rng.f32() * 100.0 < f.corrupt_pct {
                byte ^= 1 << self.rng.u8(0..8);
            }
            if self.rng.f32() * 100.0 < f.parity_pct {
                error = Some(RxError::Parity);
            }
        }

        let now = Instant::now();
        let mut st = self.shared.state.lock().unwrap();
        let visible_at = if immediate {
            now
        } else {
            let start = st.busy_until[to].max(now);
            start + self.shared.byte_time
        };
        st.busy_until[to] = st.busy_until[to].max(visible_at);
        st.rx[to].push_back(Item { visible_at, byte, error, echo });
        drop(st);
        self.shared.cv.notify_all();
        visible_at
    }
}

impl LineDriver for VirtualEndpoint {
    fn name(&self) -> String {
        format!("virtual ({})", if self.side == TESTER { "tester" } else { "ecu" })
    }

    fn send_byte(&mut self, byte: u8) {
        let peer = self.peer();
        let done = self.push(peer, byte, false, false);
        if self.shared.echo {
            self.push(self.side, byte, true, false);
        }
        // Like a blocking UART write: return once the byte is on the wire, so the
        // caller's protocol delays start after the byte, not before it.
        let left = done.saturating_duration_since(Instant::now());
        if !left.is_zero() {
            std::thread::sleep(left);
        }
    }

    fn recv_byte(&mut self, max_wait: Duration) -> Rx {
        let until = Instant::now() + max_wait;
        let mut st = self.shared.state.lock().unwrap();
        loop {
            let now = Instant::now();
            let next = st.rx[self.side].front().map(|i| i.visible_at);
            match next {
                Some(at) if at <= now => {
                    let item = st.rx[self.side].pop_front().unwrap();
                    return match item.error {
                        Some(e) => Rx::Error(item.byte, e),
                        None => Rx::Byte(item.byte),
                    };
                }
                _ if now >= until => return Rx::Empty,
                Some(at) => {
                    st = self.shared.cv.wait_timeout(st, at.min(until) - now).unwrap().0;
                }
                None => {
                    st = self.shared.cv.wait_timeout(st, until - now).unwrap().0;
                }
            }
        }
    }

    fn flush_rx(&mut self) {
        // Drops what a UART would hold by now (everything received, the echo included);
        // bytes still on the wire arrive later.
        let now = Instant::now();
        self.shared.state.lock().unwrap().rx[self.side].retain(|i| !i.echo && i.visible_at > now);
    }

    fn send_pulse(&mut self, level: bool) {
        if let Some(bits) = &mut self.bitbang {
            bits.push(level);
        }
    }

    fn switch_mode(&mut self, mode: LineMode) {
        match mode {
            LineMode::BitBangBegin => self.bitbang = Some(Vec::with_capacity(10)),
            LineMode::BitBangEnd => {
                if let Some(bits) = self.bitbang.take() {
                    // start bit, 8 data bits LSB first, stop bit
                    if bits.len() >= 10 && !bits[0] && bits[9] {
                        let byte = (0..8).fold(0u8, |b, i| b | ((bits[1 + i] as u8) << i));
                        let peer = self.peer();
                        self.push(peer, byte, false, true);
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sent_byte_is_visible_once_send_returns() {
        let (mut t, mut e, _) = pair(VirtualLineConfig::default());
        t.send_byte(0x42);
        assert_eq!(e.recv_byte(Duration::ZERO), Rx::Byte(0x42));
        assert_eq!(t.recv_byte(Duration::ZERO), Rx::Empty, "no echo by default");
    }

    #[test]
    fn five_baud_byte_is_reassembled() {
        let (mut t, mut e, _) = pair(VirtualLineConfig::default());
        t.switch_mode(LineMode::BitBangBegin);
        let byte = 0x33u8;
        t.send_pulse(false);
        for i in 0..8 {
            t.send_pulse((byte >> i) & 1 == 1);
        }
        t.send_pulse(true);
        assert_eq!(e.recv_byte(Duration::ZERO), Rx::Empty, "byte only exists after the stop bit");
        t.switch_mode(LineMode::BitBangEnd);
        assert_eq!(e.recv_byte(Duration::ZERO), Rx::Byte(0x33));
    }

    #[test]
    fn flush_drops_received_bytes_and_echo() {
        let (mut t, mut e, _) = pair(VirtualLineConfig { echo: true, ..Default::default() });
        e.send_byte(0x10);
        t.send_byte(0x99);
        t.flush_rx();
        assert_eq!(t.recv_byte(Duration::ZERO), Rx::Empty);
        assert_eq!(e.recv_byte(Duration::ZERO), Rx::Byte(0x10), "its own echo, flush is per end");
        assert_eq!(e.recv_byte(Duration::ZERO), Rx::Byte(0x99));
    }

    #[test]
    fn send_blocks_for_one_byte_time() {
        let (mut t, _e, _) = pair(VirtualLineConfig { baud: 1000, echo: false });
        let start = Instant::now();
        t.send_byte(1);
        t.send_byte(2);
        assert!(start.elapsed() >= Duration::from_millis(20), "{:?}", start.elapsed());
    }

    #[test]
    fn faults_hit_tester_bound_bytes() {
        let (mut t, mut e, faults) = pair(VirtualLineConfig::default());
        faults.set(Faults { parity_pct: 100.0, ..Default::default() });
        e.send_byte(0x55);
        assert_eq!(t.recv_byte(Duration::from_millis(5)), Rx::Error(0x55, RxError::Parity));
        faults.set(Faults { drop_pct: 100.0, ..Default::default() });
        e.send_byte(0x55);
        assert_eq!(t.recv_byte(Duration::from_millis(5)), Rx::Empty);
    }
}
