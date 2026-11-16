//! Groups the byte stream from the line into frames and explains them.

use diag_core::line::{Dir, TapEvent};
use std::time::Duration;

/// Bytes closer than this belong to the same frame. ISO 9141 inter-byte gaps
/// are at most P4 = 20 ms from the tester; frames are ≥ 25 ms (P2) apart.
const FRAME_GAP: Duration = Duration::from_millis(15);

#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub at: Duration,
    pub dir: Dir,
    pub bytes: Vec<u8>,
    pub errors: usize,
}

#[derive(Default)]
pub struct Assembler {
    current: Option<(Frame, Duration)>,
    pulses: Vec<bool>,
    pulse_start: Duration,
}

impl Assembler {
    /// Feeds one tapped byte; returns frames it completed.
    pub fn push(&mut self, ev: TapEvent) -> Vec<Frame> {
        let mut out = Vec::new();
        if ev.dir == Dir::Pulse {
            out.extend(self.flush());
            if self.pulses.is_empty() {
                self.pulse_start = ev.at;
            }
            self.pulses.push(ev.byte != 0);
            if self.pulses.len() == 10 {
                let p = std::mem::take(&mut self.pulses);
                let byte = (0..8).fold(0u8, |b, i| b | ((p[1 + i] as u8) << i));
                out.push(Frame { at: self.pulse_start, dir: Dir::Pulse, bytes: vec![byte], errors: 0 });
            }
            return out;
        }
        if let Some((f, last)) = &mut self.current {
            if f.dir == ev.dir && ev.at.saturating_sub(*last) < FRAME_GAP {
                f.bytes.push(ev.byte);
                f.errors += ev.error.is_some() as usize;
                *last = ev.at;
                return out;
            }
        }
        out.extend(self.flush());
        self.current = Some((
            Frame { at: ev.at, dir: ev.dir, bytes: vec![ev.byte], errors: ev.error.is_some() as usize },
            ev.at,
        ));
        out
    }

    /// Ends the frame in progress if the line has been quiet long enough.
    pub fn flush_if_idle(&mut self, line_now: Duration) -> Option<Frame> {
        match &self.current {
            Some((_, last)) if line_now.saturating_sub(*last) >= FRAME_GAP => self.flush(),
            _ => None,
        }
    }

    pub fn flush(&mut self) -> Option<Frame> {
        self.current.take().map(|(f, _)| f)
    }
}

/// Plain-language meaning of a frame, and whether it looks healthy.
pub fn explain(f: &Frame) -> (String, bool) {
    let b = &f.bytes;
    if f.errors > 0 {
        return (format!("{} byte(s) flagged by the UART", f.errors), false);
    }
    match (f.dir, b.as_slice()) {
        (Dir::Pulse, [a]) => (format!("Wake-up: address 0x{a:02X} sent at 5 baud"), true),
        (Dir::Rx, [0x55]) => ("Sync byte, ECU switches to 10400 baud".into(), true),
        (Dir::Rx, [0x55, k1, k2]) => (format!("Sync + key bytes KB1={k1:02X} KB2={k2:02X}"), true),
        (Dir::Rx, [k1, k2]) => (format!("Key bytes KB1={k1:02X} KB2={k2:02X} ({})", keybytes(*k1, *k2)), true),
        (Dir::Tx, [x]) => (format!("Inverted KB2 ({:02X})", !x), true),
        (Dir::Rx, [x]) if *x == !0x33u8 => ("Inverted address, init complete".into(), true),
        (_, [h0, _, _, sid, rest @ ..]) if b.len() >= 5 && matches!(h0, 0x68 | 0x48 | 0xC0..=0xC7 | 0x80..=0x87) => {
            let data_end = b.len() - 1;
            let sum = b[..data_end].iter().fold(0u8, |a, x| a.wrapping_add(*x));
            let ok = sum == b[data_end];
            let pid = rest.first().copied();
            let mut text = describe_obd(*sid, pid, &b[4..data_end]);
            if !ok {
                text.push_str(&format!("  · bad checksum (expected {sum:02X})"));
            }
            (text, ok)
        }
        _ => (String::new(), true),
    }
}

fn keybytes(k1: u8, k2: u8) -> &'static str {
    match (k1, k2) {
        (0x08, 0x08) => "ISO 9141-2",
        (0x94, 0x94) => "KWP2000",
        _ => "unknown",
    }
}

fn describe_obd(sid: u8, pid: Option<u8>, data: &[u8]) -> String {
    let (resp, mode) = if sid >= 0x40 { (true, sid - 0x40) } else { (false, sid) };
    if sid == 0x7F {
        return format!("Negative response to ${:02X}, code ${:02X}", data.first().unwrap_or(&0), data.get(1).unwrap_or(&0));
    }
    let what = match (mode, pid) {
        (0x01, Some(0x05)) => "coolant temperature",
        (0x01, Some(0x0C)) => "engine RPM",
        (0x01, Some(0x0D)) => "vehicle speed",
        (0x01, Some(_)) => "current data",
        (0x03, _) => "stored DTCs",
        (0x04, _) => "clear DTCs",
        (0x09, Some(0x01)) => "VIN message count",
        (0x09, Some(0x02)) => "VIN",
        (0x09, Some(0x03)) => "CALID message count",
        (0x09, Some(0x04)) => "calibration ID",
        (0x09, Some(_)) => "vehicle info",
        _ => "request",
    };
    let pid_txt = pid.map(|p| format!(" ${p:02X}")).unwrap_or_default();
    if !resp {
        return format!("Request  ${mode:02X}{pid_txt} · {what}");
    }
    let detail = match (mode, pid, data) {
        (0x01, Some(0x05), [_, a, ..]) => format!(" = {} °C", *a as i16 - 40),
        (0x09, Some(0x01 | 0x03), [_, n, ..]) => format!(" = {n}"),
        (0x09, Some(0x02 | 0x04), [_, n, chars @ ..]) => {
            let s: String = chars.iter().filter(|c| c.is_ascii_graphic()).map(|&c| c as char).collect();
            format!(" #{n} \"{s}\"")
        }
        _ => String::new(),
    };
    format!("Response ${mode:02X}{pid_txt} · {what}{detail}")
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(ms: u64, dir: Dir, byte: u8) -> TapEvent {
        TapEvent { at: Duration::from_millis(ms), dir, byte, error: None }
    }

    #[test]
    fn groups_by_gap_and_direction() {
        let mut a = Assembler::default();
        let mut frames = Vec::new();
        for (t, d, b) in [(0, Dir::Tx, 0x68), (5, Dir::Tx, 0x6A), (10, Dir::Tx, 0xF1), (60, Dir::Rx, 0x48), (61, Dir::Rx, 0x6B)] {
            frames.extend(a.push(ev(t, d, b)));
        }
        frames.extend(a.flush());
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].bytes, vec![0x68, 0x6A, 0xF1]);
        assert_eq!(frames[1].dir, Dir::Rx);
    }

    #[test]
    fn five_baud_pulses_become_one_frame() {
        let mut a = Assembler::default();
        let mut frames = Vec::new();
        let bits = [false, true, true, false, false, true, true, false, false, true]; // 0x33
        for (i, b) in bits.iter().enumerate() {
            frames.extend(a.push(ev(i as u64 * 200, Dir::Pulse, *b as u8)));
        }
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].bytes, vec![0x33]);
    }

    #[test]
    fn explains_coolant_response_and_checks_sum() {
        let f = Frame { at: Duration::ZERO, dir: Dir::Rx, bytes: vec![0x48, 0x6B, 0x12, 0x41, 0x05, 0x7B, 0x86], errors: 0 };
        let (text, ok) = explain(&f);
        assert!(ok, "{text}");
        assert!(text.contains("83 °C"), "{text}");
        let mut bad = f.clone();
        bad.bytes[6] ^= 1;
        assert!(!explain(&bad).1);
    }
}
