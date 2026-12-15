//! Services guide: one card per libOBD2 service (ISO 15031-5 SIDs $01-$0A), in
//! the format of the libOBD2 diagnostic quick reference: function, why we need
//! it, role in the car, values, ideal range, meaning of the values, and the
//! engine location map.
//!
//! The cards live in `assets/guide/entries.txt` (format described at its top),
//! the maps in `assets/guide/maps/`, rendered from the quick reference's
//! `fig/e46_zoom_*.svg` and supplemented with illustrated E46 views.

use diag_core::backend::Service;
use diag_core::DtcStatus;
use slint::{Rgb8Pixel, SharedPixelBuffer};
use std::sync::OnceLock;

const ENTRIES_TXT: &str = include_str!("../assets/guide/entries.txt");

/// What the Read button does for a card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Read {
    /// This libOBD2 build cannot request it yet.
    None,
    Service(Service),
    /// Reads the fault memory and shows the codes with this status.
    Dtcs(DtcStatus),
    /// Clearing the fault memory: supported with the fault memory, but done from
    /// the Fault codes page, never from a Read button.
    ClearDtcs,
}

#[derive(Debug, Clone)]
pub struct Entry {
    /// e.g. `PID $05`, `SID $02 · PID $0C`, `SID $09 VIN`. Unique.
    pub code: String,
    /// e.g. `SID $01 · Current data`.
    pub group: String,
    /// `Sensor`, `Function` or `Actuator`.
    pub kind: String,
    pub name: String,
    /// libOBD2 service name.
    pub api: String,
    pub function: String,
    pub why: String,
    pub role: String,
    pub values: String,
    pub ideal: String,
    pub meaning: String,
    /// "On your M52TU". Empty when the card has none.
    pub note: String,
    /// Key of the location map, `assets/guide/maps/<map>.png`; empty: image later.
    pub map: String,
    pub read: Read,
}

/// Which "PIDs supported" bit tells whether the car has a card's parameter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Probe {
    /// Service `sid`, PID (test ID, InfoType) `pid`.
    Pid(u8, u8),
    /// Any of these PIDs of service `sid`.
    AnyOf(u8, u8, u8),
    /// The service has no "PIDs supported" ($03 $04 $07 $0A).
    None,
}

fn hex(s: &str) -> Option<u8> {
    u8::from_str_radix(s.trim().trim_start_matches('$'), 16).ok()
}

impl Entry {
    /// What the Read button requests: the card's `read:`, else the libOBD2
    /// service its `api:` names.
    pub fn action(&self) -> Read {
        match self.read {
            Read::None => match diag_core::obd::by_name(&self.api) {
                Some(info) if info.format != diag_core::obd::Format::Nothing => Read::Service(Service::Sid(info.sid)),
                _ => Read::None,
            },
            r => r,
        }
    }

    /// libOBD2 has a service or request function for it.
    pub fn in_lib(&self) -> bool {
        diag_core::obd::by_name(&self.api).is_some() || self.api.starts_with("LibOBD2_")
    }

    /// Which "PIDs supported" bit to look at, from the card code.
    pub fn probe(&self) -> Probe {
        let c = self.code.as_str();
        if let Some(p) = c.strip_prefix("PID ").and_then(hex) {
            return Probe::Pid(0x01, p);
        }
        if let Some(p) = c.strip_prefix("SID $02 · PID ").and_then(hex) {
            return Probe::Pid(0x02, p);
        }
        if c == "SID $05 · TID $21-$FF" {
            return Probe::AnyOf(0x05, 0x21, 0xFF);
        }
        if let Some(t) = c.strip_prefix("SID $05 · TID ").and_then(hex) {
            return Probe::Pid(0x05, t);
        }
        if let Some(m) = c.strip_prefix("SID $06 · MID ").and_then(hex) {
            return Probe::Pid(0x06, m);
        }
        match c {
            "SID $08" => Probe::Pid(0x08, 0x01), // TID $01, evaporative leak test
            "SID $09 VIN" => Probe::Pid(0x09, 0x02),
            "SID $09 CALID" => Probe::Pid(0x09, 0x04),
            "SID $09 CVN" => Probe::Pid(0x09, 0x06),
            "SID $09 IPT" => Probe::Pid(0x09, 0x08),
            "SID $09 ECU name" => Probe::Pid(0x09, 0x0A),
            _ => Probe::None,
        }
    }

    /// A value that changes while driving, worth graphing over time.
    pub fn graphable(&self) -> bool {
        matches!(self.action(), Read::Service(s) if s.is_live())
    }

    /// The session request behind Read, for matching answers to cards.
    pub fn service(&self) -> Option<Service> {
        match self.action() {
            Read::Service(s) => Some(s),
            _ => None,
        }
    }
}

macro_rules! maps {
    ($($key:literal),* $(,)?) => {
        &[$(($key, include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/guide/maps/", $key, ".png")))),*]
    };
}

/// Every location map, by the key the entries use.
pub const MAPS: &[(&str, &[u8])] = maps![
    "ms42", "tests_ms42", "standard", "saved_fault", "pending_fault", "clear_fault", "fault_frame",
    "cat_bank1", "cat_bank2", "fuel_bank1", "fuel_bank2", "purge_m52",
    "lambda_test1", "lambda_test2", "lambda_test3", "lambda_test4", "lambda_test5",
    "lambda_test6", "lambda_test7", "lambda_test8", "lambda_test9", "lambda_test10",
    "trim_6", "trim_7", "trim_8", "trim_9",
    "cyl_1", "cyl_2", "cyl_3", "cyl_4", "cyl_5", "cyl_6",
    "readiness", "engine_load", "closed_loop", "rpm_m52", "iat_m52",
    "o2_all", "o2_11", "o2_12", "o2_21", "o2_22",
    "air_meter", "butterfly", "outside_probe", "spark_event", "wheel_pickup",
    "ambient", "baro", "cats", "cluster", "crank", "dme", "ect", "ect_m52tu", "fuel", "hfm", "iat", "inject",
    "load", "monitor", "o2", "pedal", "purge", "speed", "throttle", "timing", "trims", "volt", "warmup",
];

pub fn map_index(key: &str) -> Option<usize> {
    MAPS.iter().position(|(k, _)| *k == key)
}

/// Reserve the final layout before decoding. PNG's IHDR starts with width and height.
pub fn map_ratio(png: &[u8]) -> f32 {
    let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
    height as f32 / width as f32
}

fn group_label(sid: &str) -> Option<&'static str> {
    Some(match sid {
        "$01" => "SID $01 · Current data",
        // Defined by SAE J1979 after ISO 15031-5:2006, which reserves them.
        "$01 J1979" => "SID $01 · Current data, later SAE J1979 PIDs",
        "$02" => "SID $02 · Freeze frame",
        "$03" => "SID $03 · Stored trouble codes",
        "$04" => "SID $04 · Clear trouble codes",
        "$05" => "SID $05 · Oxygen sensor tests",
        "$06" => "SID $06 · Monitor test results",
        "$07" => "SID $07 · Pending trouble codes",
        "$08" => "SID $08 · On-board tests",
        "$09" => "SID $09 · Vehicle information",
        "$0A" => "SID $0A · Permanent trouble codes",
        _ => return None,
    })
}

fn read_from(key: &str) -> Option<Read> {
    Some(match key {
        "" => Read::None,
        "coolant" => Read::Service(Service::CoolantTemp),
        "vin" => Read::Service(Service::Vin),
        "calid" => Read::Service(Service::CalId),
        "dtc-stored" => Read::Dtcs(DtcStatus::Stored),
        "dtc-pending" => Read::Dtcs(DtcStatus::Pending),
        "dtc-permanent" => Read::Dtcs(DtcStatus::Permanent),
        "dtc-clear" => Read::ClearDtcs,
        _ => return None,
    })
}

/// Parses `entries.txt`. Errors name the line, so a typo fails the tests, not the user.
pub fn parse(text: &str) -> Result<Vec<Entry>, String> {
    let mut out: Vec<Entry> = Vec::new();
    let mut cur: Option<Entry> = None;
    let mut last_key = String::new();

    let finish = |e: Entry, out: &mut Vec<Entry>| -> Result<(), String> {
        for (field, v) in [("sid", &e.group), ("kind", &e.kind), ("name", &e.name), ("api", &e.api)] {
            if v.is_empty() {
                return Err(format!("{}: no {field}", e.code));
            }
        }
        if !e.map.is_empty() && map_index(&e.map).is_none() {
            return Err(format!("{}: unknown map {:?}", e.code, e.map));
        }
        out.push(e);
        Ok(())
    };

    for (n, line) in text.lines().enumerate() {
        let n = n + 1;
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(code) = line.strip_prefix("== ") {
            if let Some(e) = cur.take() {
                finish(e, &mut out)?;
            }
            let code = code.trim().to_string();
            if out.iter().any(|e| e.code == code) {
                return Err(format!("line {n}: {code} is defined twice"));
            }
            cur = Some(Entry {
                code,
                group: String::new(),
                kind: String::new(),
                name: String::new(),
                api: String::new(),
                function: String::new(),
                why: String::new(),
                role: String::new(),
                values: String::new(),
                ideal: String::new(),
                meaning: String::new(),
                note: String::new(),
                map: String::new(),
                read: Read::None,
            });
            last_key.clear();
            continue;
        }
        let Some(e) = cur.as_mut() else {
            return Err(format!("line {n}: text before the first card"));
        };
        if line.starts_with(char::is_whitespace) {
            let field = text_field(e, &last_key).ok_or_else(|| format!("line {n}: continuation of {last_key:?}"))?;
            field.push('\n');
            field.push_str(line.trim());
            continue;
        }
        let (key, value) = line.split_once(':').ok_or_else(|| format!("line {n}: expected key: value"))?;
        let (key, value) = (key.trim(), value.trim());
        match key {
            "like" => {
                let base = out.iter().find(|b| b.code == value).ok_or_else(|| format!("line {n}: like {value}: no such card before it"))?;
                *e = Entry { code: e.code.clone(), ..base.clone() };
            }
            "sid" => e.group = group_label(value).ok_or_else(|| format!("line {n}: unknown sid {value}"))?.to_string(),
            "map" => e.map = value.to_string(),
            "read" => e.read = read_from(value).ok_or_else(|| format!("line {n}: unknown read {value}"))?,
            _ => {
                let field = text_field(e, key).ok_or_else(|| format!("line {n}: unknown key {key}"))?;
                *field = value.to_string();
            }
        }
        last_key = key.to_string();
    }
    if let Some(e) = cur.take() {
        finish(e, &mut out)?;
    }
    Ok(out)
}

fn text_field<'a>(e: &'a mut Entry, key: &str) -> Option<&'a mut String> {
    Some(match key {
        "kind" => &mut e.kind,
        "name" => &mut e.name,
        "api" => &mut e.api,
        "function" => &mut e.function,
        "why" => &mut e.why,
        "role" => &mut e.role,
        "values" => &mut e.values,
        "ideal" => &mut e.ideal,
        "meaning" => &mut e.meaning,
        "note" => &mut e.note,
        _ => return None,
    })
}

/// Every card, parsed once. The file is part of the binary, so a parse error is a build mistake.
pub fn entries() -> &'static [Entry] {
    static ENTRIES: OnceLock<Vec<Entry>> = OnceLock::new();
    ENTRIES.get_or_init(|| parse(ENTRIES_TXT).unwrap_or_else(|e| panic!("assets/guide/entries.txt: {e}")))
}

/// Decodes an embedded PNG. The assets are ours, so a bad one is a build mistake.
pub fn pixels(png: &[u8]) -> SharedPixelBuffer<Rgb8Pixel> {
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .expect("embedded guide image is a valid PNG")
        .into_rgb8();
    SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(img.as_raw(), img.width(), img.height())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_parse_and_are_complete() {
        let all = parse(ENTRIES_TXT).unwrap();
        assert_eq!(all.len(), 263, "one card per ISO 15031-5 parameter, plus the later SAE J1979 PIDs");
        for e in &all {
            for (field, v) in [("function", &e.function), ("why", &e.why), ("role", &e.role), ("values", &e.values)] {
                assert!(!v.is_empty(), "{}: no {field}", e.code);
            }
        }
    }

    #[test]
    fn e46_views_follow_the_sensor_and_bank() {
        let all = entries();
        let map = |code: &str| all.iter().find(|e| e.code == code).unwrap().map.as_str();
        for pid in ["03", "04", "05", "06", "07", "08", "09", "0C", "0D", "0F"] {
            assert_eq!(map(&format!("SID $02 · PID ${pid}")), map(&format!("PID ${pid}")));
        }
        for (mid, key) in [(1, "o2_11"), (2, "o2_12"), (5, "o2_21"), (6, "o2_22")] {
            for test in [mid, mid + 0x40] {
                assert_eq!(map(&format!("SID $06 · MID ${test:02X}")), key);
            }
        }
        assert_eq!(map("SID $06 · MID $03"), "o2");
        assert_eq!(map("SID $06 · MID $23"), "cats");
        assert_eq!(map("SID $06 · MID $A8"), "crank");
    }

    #[test]
    fn every_libobd2_service_has_a_card() {
        let all = parse(ENTRIES_TXT).unwrap();
        // The libobd2_sid_t services of libOBD2 v0.2.0, plus the $05 / $06 / $08 request functions.
        let apis: Vec<&str> = all.iter().map(|e| e.api.as_str()).collect();
        for api in [
            "OBD_GET_VIN", "OBD_GET_CALID", "OBD_GET_CVN", "OBD_GET_IPT", "OBD_GET_COOLANT_TEMP",
            "OBD_GET_PIDS_SUPPORTED_41_60", "OBD_GET_O2_SENSORS_PRESENT_4BANKS", "OBD_GET_WIDE_O2_I_B2S4",
            "OBD_GET_MAX_MAF", "OBD_GET_FF_INTAKE_AIR_TEMP", "OBD_GET_PERMANENT_DTCS", "OBD_CLEAR_DTCS",
            "LibOBD2_RequestO2SensorTest()", "LibOBD2_RequestMonitorTests()", "LibOBD2_RequestControl()",
        ] {
            assert!(apis.contains(&api), "{api} has no card");
        }
    }

    #[test]
    fn every_iso_15031_5_current_data_pid_has_a_card() {
        // ISO 15031-5:2006 Annex B defines $01 PIDs $00-$5A; $5B-$FF are reserved there.
        let all = parse(ENTRIES_TXT).unwrap();
        let has = |code: &str| all.iter().any(|e| e.code == code);
        for pid in 0x00..=0x5A_u8 {
            let code = format!("PID ${pid:02X}");
            assert!(has(&code), "{code} has no card");
        }
        for t in 1..=0x0A_u8 {
            assert!(has(&format!("SID $05 · TID ${t:02X}")), "$05 TID ${t:02X}");
        }
        for m in [0x01_u8, 0x10, 0x21, 0x24, 0x31, 0x39, 0x3D, 0x41, 0x50, 0x61, 0x71, 0x81, 0xA1, 0xAD] {
            assert!(has(&format!("SID $06 · MID ${m:02X}")), "$06 MID ${m:02X}");
        }
        assert!(has("SID $09 ECU name"));
    }

    #[test]
    fn like_copies_then_overrides() {
        let all = parse(ENTRIES_TXT).unwrap();
        let b2s2 = all.iter().find(|e| e.code == "PID $19").unwrap();
        assert_eq!(b2s2.api, "OBD_GET_O2_B2S2");
        let b1s2 = all.iter().find(|e| e.code == "PID $15").unwrap();
        assert_eq!(b2s2.why, b1s2.why);
        assert_eq!(b1s2.map, "o2_12");
        assert_eq!(b2s2.map, "o2_22");
        let cvn = all.iter().find(|e| e.code == "SID $09 CVN").unwrap();
        assert_eq!(cvn.read, Read::None, "an empty read: clears the inherited one");
        let cvn_sid = diag_core::obd::by_name("OBD_GET_CVN").unwrap().sid;
        assert_eq!(cvn.action(), Read::Service(Service::Sid(cvn_sid)), "then its api: decides");
    }

    #[test]
    fn reports_mistakes_with_the_line() {
        assert!(parse("== A\nsid: $01\nkind: x\nname: n\napi: a\nmap: nope\n").unwrap_err().contains("unknown map"));
        assert!(parse("== A\nbogus: 1\n").unwrap_err().contains("line 2"));
        assert!(parse("== A\nlike: B\n").unwrap_err().contains("no such card"));
    }

    #[test]
    fn every_map_decodes() {
        for (key, png) in MAPS {
            let buf = pixels(png);
            assert!(buf.width() > 0, "{key}");
            assert_eq!(map_ratio(png), buf.height() as f32 / buf.width() as f32, "{key}");
        }
    }

    #[test]
    fn numbers_graph_text_does_not() {
        let all = parse(ENTRIES_TXT).unwrap();
        let card = |c: &str| all.iter().find(|e| e.code == c).unwrap();
        assert!(card("PID $05").graphable());
        assert!(card("PID $0C").graphable(), "rpm through libOBD2");
        assert!(!card("PID $14").graphable(), "O2 struct is shown as text");
        assert!(!card("SID $09 VIN").graphable());
        assert!(!card("PID $5C").graphable(), "not in libOBD2");
    }

    #[test]
    fn lib_and_probe() {
        let all = parse(ENTRIES_TXT).unwrap();
        let card = |c: &str| all.iter().find(|e| e.code == c).unwrap();
        assert!(card("PID $0C").in_lib() && !card("PID $5C").in_lib());
        assert!(card("SID $06 · MID $21").in_lib(), "via LibOBD2_RequestMonitorTests");
        assert_eq!(card("PID $0C").probe(), Probe::Pid(1, 0x0C));
        assert_eq!(card("SID $02 · PID $0C").probe(), Probe::Pid(2, 0x0C));
        assert_eq!(card("SID $06 · MID $A5").probe(), Probe::Pid(6, 0xA5));
        assert_eq!(card("SID $09 ECU name").probe(), Probe::Pid(9, 0x0A));
        // Only the DTC services have no "PIDs supported".
        let unprobed: Vec<&str> = all.iter().filter(|e| e.probe() == Probe::None).map(|e| e.code.as_str()).collect();
        assert_eq!(unprobed, ["SID $03", "SID $07", "SID $0A", "SID $04"]);
        // Every libOBD2 $01 / $02 / $09 service reads through the generic path or a dedicated one.
        for e in all.iter().filter(|e| diag_core::obd::by_name(&e.api).is_some() && e.api != "OBD_CLEAR_DTCS") {
            assert_ne!(e.action(), Read::None, "{} has no Read", e.code);
        }
    }
}
