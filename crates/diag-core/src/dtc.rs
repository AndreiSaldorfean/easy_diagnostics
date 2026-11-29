//! Diagnostic trouble codes (fault memory) and the watch that spots new ones.
//!
//! Codes travel in the OBD2 mode $03 two-byte format everywhere (bridge
//! protocol, future libOBD2 API), so every backend decodes them the same way.

use std::collections::BTreeMap;
use std::fmt;

/// Where a code sits in the ECU's fault memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DtcStatus {
    /// Confirmed and stored (mode $03).
    Stored,
    /// Seen in the current or last drive cycle, not confirmed yet (mode $07).
    Pending,
    /// Cannot be cleared by a scan tool (mode $0A).
    Permanent,
}

impl DtcStatus {
    pub fn label(&self) -> &'static str {
        match self {
            DtcStatus::Stored => "stored",
            DtcStatus::Pending => "pending",
            DtcStatus::Permanent => "permanent",
        }
    }

    fn wire(&self) -> u8 {
        match self {
            DtcStatus::Stored => 0,
            DtcStatus::Pending => 1,
            DtcStatus::Permanent => 2,
        }
    }

    fn from_wire(b: u8) -> Self {
        match b {
            1 => DtcStatus::Pending,
            2 => DtcStatus::Permanent,
            _ => DtcStatus::Stored,
        }
    }
}

/// One trouble code, e.g. `P0217`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Dtc {
    pub code: String,
    pub status: DtcStatus,
}

impl Dtc {
    pub fn new(code: &str, status: DtcStatus) -> Self {
        Dtc { code: code.to_ascii_uppercase(), status }
    }

    /// Decodes the two bytes of OBD2 mode $03: `[A, B]`, where A's top two
    /// bits pick P/C/B/U and the remaining 14 bits are four hex digits.
    pub fn from_obd_bytes(a: u8, b: u8, status: DtcStatus) -> Self {
        let letter = ['P', 'C', 'B', 'U'][(a >> 6) as usize];
        Dtc { code: format!("{letter}{}{:X}{:02X}", (a >> 4) & 0x3, a & 0xF, b), status }
    }

    /// The two mode $03 bytes for this code. `None` if the code is malformed.
    pub fn to_obd_bytes(&self) -> Option<[u8; 2]> {
        let c = self.code.as_bytes();
        if c.len() != 5 {
            return None;
        }
        let sys = match c[0] {
            b'P' => 0,
            b'C' => 1,
            b'B' => 2,
            b'U' => 3,
            _ => return None,
        };
        let d1 = (c[1] as char).to_digit(4)? as u8;
        let rest = u16::from_str_radix(std::str::from_utf8(&c[2..]).ok()?, 16).ok()?;
        Some([(sys << 6) | (d1 << 4) | (rest >> 8) as u8, rest as u8])
    }

    pub fn description(&self) -> &'static str {
        describe(&self.code)
    }

    /// "Powertrain", "Chassis", ...
    pub fn system(&self) -> &'static str {
        match self.code.as_bytes().first() {
            Some(b'P') => "Powertrain",
            Some(b'C') => "Chassis",
            Some(b'B') => "Body",
            Some(b'U') => "Network",
            _ => "Unknown",
        }
    }
}

impl fmt::Display for Dtc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.code, self.description())
    }
}

/// Wire format of a DTC list (bridge RESULT body): 3 bytes per code, `A, B, status`.
pub fn encode_list(list: &[Dtc]) -> Vec<u8> {
    list.iter()
        .filter_map(|d| d.to_obd_bytes().map(|[a, b]| [a, b, d.status.wire()]))
        .flatten()
        .collect()
}

pub fn decode_list(raw: &[u8]) -> Vec<Dtc> {
    raw.chunks_exact(3).map(|c| Dtc::from_obd_bytes(c[0], c[1], DtcStatus::from_wire(c[2]))).collect()
}

/// Generic SAE descriptions for common codes. Manufacturer-specific codes
/// (P1xxx, DS2 fault numbers) fall back to a generic text.
pub fn describe(code: &str) -> &'static str {
    match code {
        "P0100" => "Mass air flow circuit malfunction",
        "P0101" => "Mass air flow circuit range/performance",
        "P0110" => "Intake air temperature circuit malfunction",
        "P0115" => "Engine coolant temperature circuit malfunction",
        "P0116" => "Engine coolant temperature circuit range/performance",
        "P0117" => "Engine coolant temperature circuit low input",
        "P0118" => "Engine coolant temperature circuit high input",
        "P0120" => "Throttle position sensor circuit malfunction",
        "P0128" => "Coolant thermostat (temperature below regulating temperature)",
        "P0130" => "O2 sensor circuit malfunction (bank 1 sensor 1)",
        "P0133" => "O2 sensor circuit slow response (bank 1 sensor 1)",
        "P0171" => "System too lean (bank 1)",
        "P0172" => "System too rich (bank 1)",
        "P0217" => "Engine overtemperature condition",
        "P0300" => "Random/multiple cylinder misfire detected",
        "P0301" => "Cylinder 1 misfire detected",
        "P0302" => "Cylinder 2 misfire detected",
        "P0303" => "Cylinder 3 misfire detected",
        "P0304" => "Cylinder 4 misfire detected",
        "P0325" => "Knock sensor 1 circuit malfunction",
        "P0335" => "Crankshaft position sensor A circuit malfunction",
        "P0340" => "Camshaft position sensor circuit malfunction",
        "P0400" => "Exhaust gas recirculation flow malfunction",
        "P0420" => "Catalyst system efficiency below threshold (bank 1)",
        "P0440" => "Evaporative emission control system malfunction",
        "P0442" => "Evaporative emission system leak detected (small leak)",
        "P0455" => "Evaporative emission system leak detected (large leak)",
        "P0500" => "Vehicle speed sensor malfunction",
        "P0505" => "Idle control system malfunction",
        "P0562" => "System voltage low",
        "P0563" => "System voltage high",
        "P0600" => "Serial communication link malfunction",
        "P0700" => "Transmission control system malfunction",
        _ => match code.as_bytes() {
            [b'P', b'1', ..] | [b'P', b'3', ..] => "Manufacturer-specific powertrain code",
            [b'P', ..] => "Generic powertrain code",
            [b'C', ..] => "Chassis code",
            [b'B', ..] => "Body code",
            [b'U', ..] => "Network communication code",
            _ => "Unknown code",
        },
    }
}

/// Codes that appeared or disappeared since the previous read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DtcDiff {
    pub new: Vec<Dtc>,
    pub cleared: Vec<Dtc>,
}

/// Remembers the fault memory read at connect (the baseline) and reports
/// what changes on later reads.
#[derive(Debug, Default)]
pub struct DtcWatch {
    /// Code → status, from the last read. `None` until the baseline is taken.
    known: Option<BTreeMap<String, Dtc>>,
}

impl DtcWatch {
    pub fn reset(&mut self) {
        self.known = None;
    }

    pub fn has_baseline(&self) -> bool {
        self.known.is_some()
    }

    /// Feeds a fresh read. The first one becomes the baseline and reports nothing.
    /// A code that changes status (pending → stored) counts as new.
    pub fn update(&mut self, list: &[Dtc]) -> DtcDiff {
        let now: BTreeMap<String, Dtc> = list.iter().map(|d| (d.code.clone(), d.clone())).collect();
        let diff = match &self.known {
            None => DtcDiff::default(),
            Some(old) => DtcDiff {
                new: now.values().filter(|d| old.get(&d.code) != Some(d)).cloned().collect(),
                cleared: old.values().filter(|d| !now.contains_key(&d.code)).cloned().collect(),
            },
        };
        self.known = Some(now);
        diff
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obd_bytes_round_trip() {
        for code in ["P0217", "P0420", "C1234", "B0001", "U0100", "P3FFF"] {
            let d = Dtc::new(code, DtcStatus::Stored);
            let [a, b] = d.to_obd_bytes().unwrap();
            assert_eq!(Dtc::from_obd_bytes(a, b, DtcStatus::Stored), d);
        }
        // SAE J1979 example: 0x01 0x33 is P0133.
        assert_eq!(Dtc::from_obd_bytes(0x01, 0x33, DtcStatus::Stored).code, "P0133");
        assert_eq!(Dtc::new("X0000", DtcStatus::Stored).to_obd_bytes(), None);
    }

    #[test]
    fn list_round_trips() {
        let list = vec![Dtc::new("P0300", DtcStatus::Stored), Dtc::new("P0171", DtcStatus::Pending)];
        assert_eq!(decode_list(&encode_list(&list)), list);
    }

    #[test]
    fn watch_reports_only_changes_after_the_baseline() {
        let mut w = DtcWatch::default();
        let p0300 = Dtc::new("P0300", DtcStatus::Stored);
        let p0171 = Dtc::new("P0171", DtcStatus::Pending);
        assert_eq!(w.update(std::slice::from_ref(&p0300)), DtcDiff::default());
        assert_eq!(w.update(std::slice::from_ref(&p0300)), DtcDiff::default());

        let d = w.update(&[p0300.clone(), p0171.clone()]);
        assert_eq!(d.new, vec![p0171.clone()]);

        // pending → stored is news too
        let stored = Dtc::new("P0171", DtcStatus::Stored);
        assert_eq!(w.update(&[p0300.clone(), stored.clone()]).new, vec![stored.clone()]);

        let d = w.update(&[stored]);
        assert_eq!(d.cleared, vec![p0300]);
        assert!(d.new.is_empty());
    }
}
