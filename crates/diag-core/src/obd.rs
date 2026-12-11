//! Every libOBD2 service (`libobd2_sid_t`) and how to turn the value
//! `LibOBD2_RequestService` writes into something to show.
//!
//! libOBD2 decodes the answer itself and writes a C value in host byte order:
//! a float, an integer, a string or one of its structs. [`decode`] reads that
//! value back; the table below says which one each service writes (see the
//! comments of `libobd2_sid_t` in `libobd2_services.h`).

use crate::dtc::{Dtc, DtcStatus};
use crate::{DiagError, Result, Value};
use libobd2_sys as sys;

/// The C value a service writes into `response`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Format {
    F32(&'static str),
    U8(&'static str),
    U16(&'static str),
    U32(&'static str),
    I16(&'static str),
    Bool,
    /// `uint32_t` "PIDs supported" bitmap for PIDs base+1 .. base+$20.
    Bitmap(u8),
    /// `uint16_t` DTC, 0 = none.
    Dtc,
    /// `uint16_t[n]` DTCs.
    Dtcs,
    Vin,
    CalIds,
    Cvn,
    Ipt,
    MonitorStatus,
    Monitors,
    FuelSystem,
    SecondaryAir,
    O2Present2Banks,
    O2Present4Banks,
    ObdStandard,
    O2,
    WideV,
    WideI,
    MaxValues,
    /// No data (clear DTCs).
    Nothing,
}

impl Format {
    /// A number that changes while driving, worth graphing.
    pub fn is_numeric(&self) -> bool {
        matches!(self, Format::F32(_) | Format::U8(_) | Format::U16(_) | Format::U32(_) | Format::I16(_))
    }
}

/// One libOBD2 service.
#[derive(Debug, Clone, Copy)]
pub struct SidInfo {
    /// The `libobd2_sid_t` name, e.g. `OBD_GET_ENGINE_RPM`.
    pub name: &'static str,
    /// Its `libobd2_sid_t` value.
    pub sid: u32,
    pub format: Format,
}

macro_rules! sids {
    ($($name:ident => $fmt:expr,)*) => {
        /// Every `libobd2_sid_t` service of the libOBD2 this crate is built against.
        pub const SIDS: &[SidInfo] = &[$(SidInfo {
            name: stringify!($name),
            sid: sys::libobd2_sid_t::$name,
            format: { use Format::*; $fmt },
        }),*];
    };
}

sids! {
    OBD_GET_VIN => Vin,
    OBD_GET_CALID => CalIds,
    OBD_GET_CVN => Cvn,
    OBD_GET_IPT => Ipt,
    OBD_GET_COOLANT_TEMP => I16("°C"),
    OBD_GET_PIDS_SUPPORTED_01_20 => Bitmap(0x00),
    OBD_GET_PIDS_SUPPORTED_21_40 => Bitmap(0x20),
    OBD_GET_PIDS_SUPPORTED_41_60 => Bitmap(0x40),
    OBD_GET_MONITOR_STATUS => MonitorStatus,
    OBD_GET_FREEZE_DTC => Dtc,
    OBD_GET_ENGINE_LOAD => F32("%"),
    OBD_GET_SHORT_FUEL_TRIM_BANK1 => F32("%"),
    OBD_GET_LONG_FUEL_TRIM_BANK1 => F32("%"),
    OBD_GET_SHORT_FUEL_TRIM_BANK2 => F32("%"),
    OBD_GET_LONG_FUEL_TRIM_BANK2 => F32("%"),
    OBD_GET_FUEL_PRESSURE => U16("kPa"),
    OBD_GET_INTAKE_MAP => U8("kPa"),
    OBD_GET_ENGINE_RPM => F32("rpm"),
    OBD_GET_VEHICLE_SPEED => U8("km/h"),
    OBD_GET_TIMING_ADVANCE => F32("°"),
    OBD_GET_INTAKE_AIR_TEMP => I16("°C"),
    OBD_GET_MAF_FLOW_RATE => F32("g/s"),
    OBD_GET_THROTTLE_POSITION => F32("%"),
    OBD_GET_RUN_TIME => U16("s"),
    OBD_GET_DISTANCE_WITH_MIL => U16("km"),
    OBD_GET_FUEL_RAIL_PRESSURE => F32("kPa"),
    OBD_GET_FUEL_RAIL_GAUGE_PRESSURE => U32("kPa"),
    OBD_GET_COMMANDED_EGR => F32("%"),
    OBD_GET_EGR_ERROR => F32("%"),
    OBD_GET_EVAP_PURGE => F32("%"),
    OBD_GET_FUEL_LEVEL => F32("%"),
    OBD_GET_WARMUPS_SINCE_CLEAR => U8(""),
    OBD_GET_DISTANCE_SINCE_CLEAR => U16("km"),
    OBD_GET_EVAP_VAPOR_PRESSURE => F32("Pa"),
    OBD_GET_BAROMETRIC_PRESSURE => U8("kPa"),
    OBD_GET_CAT_TEMP_B1S1 => F32("°C"),
    OBD_GET_CAT_TEMP_B2S1 => F32("°C"),
    OBD_GET_CAT_TEMP_B1S2 => F32("°C"),
    OBD_GET_CAT_TEMP_B2S2 => F32("°C"),
    OBD_GET_MODULE_VOLTAGE => F32("V"),
    OBD_GET_ABSOLUTE_LOAD => F32("%"),
    OBD_GET_RELATIVE_THROTTLE => F32("%"),
    OBD_GET_AMBIENT_AIR_TEMP => I16("°C"),
    OBD_GET_TIME_WITH_MIL => U16("min"),
    OBD_GET_TIME_SINCE_CLEAR => U16("min"),
    OBD_GET_FUEL_SYSTEM_STATUS => FuelSystem,
    OBD_GET_SECONDARY_AIR_STATUS => SecondaryAir,
    OBD_GET_O2_SENSORS_PRESENT => O2Present2Banks,
    OBD_GET_O2_SENSORS_PRESENT_4BANKS => O2Present4Banks,
    OBD_GET_OBD_STANDARD => ObdStandard,
    OBD_GET_PTO_STATUS => Bool,
    OBD_GET_MONITOR_STATUS_DRIVE_CYCLE => Monitors,
    OBD_GET_COMMANDED_LAMBDA => F32("λ"),
    OBD_GET_THROTTLE_POSITION_B => F32("%"),
    OBD_GET_THROTTLE_POSITION_C => F32("%"),
    OBD_GET_PEDAL_POSITION_D => F32("%"),
    OBD_GET_PEDAL_POSITION_E => F32("%"),
    OBD_GET_PEDAL_POSITION_F => F32("%"),
    OBD_GET_THROTTLE_ACTUATOR => F32("%"),
    OBD_GET_O2_B1S1 => O2,
    OBD_GET_O2_B1S2 => O2,
    OBD_GET_O2_B1S3 => O2,
    OBD_GET_O2_B1S4 => O2,
    OBD_GET_O2_B2S1 => O2,
    OBD_GET_O2_B2S2 => O2,
    OBD_GET_O2_B2S3 => O2,
    OBD_GET_O2_B2S4 => O2,
    OBD_GET_WIDE_O2_V_B1S1 => WideV,
    OBD_GET_WIDE_O2_V_B1S2 => WideV,
    OBD_GET_WIDE_O2_V_B1S3 => WideV,
    OBD_GET_WIDE_O2_V_B1S4 => WideV,
    OBD_GET_WIDE_O2_V_B2S1 => WideV,
    OBD_GET_WIDE_O2_V_B2S2 => WideV,
    OBD_GET_WIDE_O2_V_B2S3 => WideV,
    OBD_GET_WIDE_O2_V_B2S4 => WideV,
    OBD_GET_WIDE_O2_I_B1S1 => WideI,
    OBD_GET_WIDE_O2_I_B1S2 => WideI,
    OBD_GET_WIDE_O2_I_B1S3 => WideI,
    OBD_GET_WIDE_O2_I_B1S4 => WideI,
    OBD_GET_WIDE_O2_I_B2S1 => WideI,
    OBD_GET_WIDE_O2_I_B2S2 => WideI,
    OBD_GET_WIDE_O2_I_B2S3 => WideI,
    OBD_GET_WIDE_O2_I_B2S4 => WideI,
    OBD_GET_MAX_VALUES => MaxValues,
    OBD_GET_MAX_MAF => U16("g/s"),
    OBD_GET_FF_DTC => Dtc,
    OBD_GET_FF_COOLANT_TEMP => I16("°C"),
    OBD_GET_FF_ENGINE_RPM => F32("rpm"),
    OBD_GET_FF_VEHICLE_SPEED => U8("km/h"),
    OBD_GET_FF_FUEL_SYSTEM_STATUS => FuelSystem,
    OBD_GET_FF_ENGINE_LOAD => F32("%"),
    OBD_GET_FF_SHORT_FUEL_TRIM_BANK1 => F32("%"),
    OBD_GET_FF_LONG_FUEL_TRIM_BANK1 => F32("%"),
    OBD_GET_FF_SHORT_FUEL_TRIM_BANK2 => F32("%"),
    OBD_GET_FF_LONG_FUEL_TRIM_BANK2 => F32("%"),
    OBD_GET_FF_INTAKE_MAP => U8("kPa"),
    OBD_GET_FF_INTAKE_AIR_TEMP => I16("°C"),
    OBD_GET_STORED_DTCS => Dtcs,
    OBD_GET_PENDING_DTCS => Dtcs,
    OBD_GET_PERMANENT_DTCS => Dtcs,
    OBD_CLEAR_DTCS => Nothing,
}

pub fn by_sid(sid: u32) -> Option<&'static SidInfo> {
    SIDS.iter().find(|s| s.sid == sid)
}

pub fn by_name(name: &str) -> Option<&'static SidInfo> {
    SIDS.iter().find(|s| s.name == name)
}

fn short(what: &str, raw: &[u8], need: usize) -> DiagError {
    DiagError::Protocol(format!("{what}: {} bytes, expected {need}", raw.len()))
}

fn get<const N: usize>(raw: &[u8], at: usize, what: &str) -> Result<[u8; N]> {
    raw.get(at..at + N).and_then(|b| b.try_into().ok()).ok_or_else(|| short(what, raw, at + N))
}

/// Reads a libOBD2 struct out of the response buffer, which may not be aligned for it.
fn read_struct<T: Copy>(raw: &[u8], what: &str) -> Result<T> {
    if raw.len() < std::mem::size_of::<T>() {
        return Err(short(what, raw, std::mem::size_of::<T>()));
    }
    // SAFETY: the length is checked; T is a plain-old-data C struct from the bindings.
    Ok(unsafe { std::ptr::read_unaligned(raw.as_ptr() as *const T) })
}

fn text(b: &[u8]) -> String {
    b.iter().filter(|c| c.is_ascii_graphic() || **c == b' ').map(|&c| c as char).collect::<String>().trim().to_string()
}

fn dtc(word: u16) -> Option<String> {
    (word != 0).then(|| Dtc::from_obd_bytes((word >> 8) as u8, word as u8, DtcStatus::Stored).code)
}

fn names(bits: u8, table: &'static [(u8, &'static str)]) -> Vec<&'static str> {
    table.iter().filter(|(b, _)| bits & b != 0).map(|(_, n)| *n).collect()
}

const FUELSYS: &[(u8, &str)] = &[(0x01, "open loop"), (0x02, "closed loop"), (0x04, "open loop (driving)"), (0x08, "open loop (fault)"), (0x10, "closed loop (O2 sensor fault)")];
const CONTINUOUS: &[(u8, &str)] = &[(0x01, "misfire"), (0x02, "fuel system"), (0x04, "components")];
const NON_CONTINUOUS: &[(u8, &str)] = &[(0x01, "catalyst"), (0x02, "heated catalyst"), (0x04, "EVAP"), (0x08, "secondary air"), (0x10, "A/C refrigerant"), (0x20, "O2 sensor"), (0x40, "O2 heater"), (0x80, "EGR")];

fn monitors(m: &sys::libobd2_monitors_t) -> String {
    let mut supported = names(m.continuousSupported, CONTINUOUS);
    supported.extend(names(m.nonContinuousSupported, NON_CONTINUOUS));
    let mut incomplete = names(m.continuousIncomplete & m.continuousSupported, CONTINUOUS);
    incomplete.extend(names(m.nonContinuousIncomplete & m.nonContinuousSupported, NON_CONTINUOUS));
    let inc = if incomplete.is_empty() { "all complete".to_string() } else { format!("incomplete: {}", incomplete.join(", ")) };
    format!("{} monitors, {inc}", supported.len())
}

fn obd_standard(code: u8) -> String {
    let name = match code {
        1 => "OBD II (CARB)",
        2 => "OBD (EPA)",
        3 => "OBD and OBD II",
        4 => "OBD I",
        5 => "not OBD compliant",
        6 => "EOBD",
        7 => "EOBD and OBD II",
        8 => "EOBD and OBD",
        9 => "EOBD, OBD and OBD II",
        10 => "JOBD",
        11 => "JOBD and OBD II",
        12 => "JOBD and EOBD",
        13 => "JOBD, EOBD and OBD II",
        _ => return format!("code {code}"),
    };
    format!("{name} ({code})")
}

/// Turns the bytes `LibOBD2_RequestService` wrote for `info` into a value.
pub fn decode(info: &SidInfo, raw: &[u8]) -> Result<Value> {
    let w = info.name;
    let num = |value: f64, unit: &'static str| Ok(Value::Number { value, unit });
    match info.format {
        Format::F32(u) => num(f32::from_ne_bytes(get(raw, 0, w)?) as f64, u),
        Format::U8(u) => num(get::<1>(raw, 0, w)?[0] as f64, u),
        Format::U16(u) => num(u16::from_ne_bytes(get(raw, 0, w)?) as f64, u),
        Format::U32(u) => num(u32::from_ne_bytes(get(raw, 0, w)?) as f64, u),
        Format::I16(u) => num(i16::from_ne_bytes(get(raw, 0, w)?) as f64, u),
        Format::Bool => Ok(Value::Text(if get::<1>(raw, 0, w)?[0] != 0 { "active".into() } else { "off".into() })),
        Format::Bitmap(base) => {
            let bits = u32::from_ne_bytes(get(raw, 0, w)?);
            let pids: Vec<String> = (0..32u32)
                .filter(|i| bits & (1 << (31 - i)) != 0)
                .map(|i| format!("${:02X}", base as u32 + i + 1))
                .collect();
            Ok(Value::Text(if pids.is_empty() { "none".into() } else { pids.join(" ") }))
        }
        Format::Dtc => Ok(Value::Text(dtc(u16::from_ne_bytes(get(raw, 0, w)?)).unwrap_or_else(|| "none".into()))),
        Format::Dtcs => {
            let codes: Vec<String> = raw.chunks_exact(2).filter_map(|c| dtc(u16::from_ne_bytes([c[0], c[1]]))).collect();
            Ok(Value::Text(if codes.is_empty() { "No codes".into() } else { codes.join("  ") }))
        }
        Format::Vin => Ok(Value::Text(text(raw))),
        Format::CalIds => Ok(Value::Text(raw.chunks(16).map(text).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "))),
        Format::Cvn => Ok(Value::Text(
            raw.chunks_exact(4).map(|c| c.iter().map(|b| format!("{b:02X}")).collect::<String>()).collect::<Vec<_>>().join(", "),
        )),
        Format::Ipt => {
            let c: Vec<u16> = raw.chunks_exact(2).map(|p| u16::from_be_bytes([p[0], p[1]])).collect();
            if c.len() < 2 {
                return Err(short(w, raw, 4));
            }
            let mut parts = vec![format!("drive cycles {}", c[0]), format!("ignitions {}", c[1])];
            for (i, name) in ["catalyst B1", "catalyst B2", "O2 sensor B1", "O2 sensor B2", "EGR", "secondary air", "EVAP"].iter().enumerate() {
                if let (Some(done), Some(cond)) = (c.get(2 + 2 * i), c.get(3 + 2 * i)) {
                    parts.push(format!("{name} {done}/{cond}"));
                }
            }
            Ok(Value::Text(parts.join(", ")))
        }
        Format::MonitorStatus => {
            let s: sys::libobd2_monitor_status_t = read_struct(raw, w)?;
            Ok(Value::Text(format!("MIL {}, {} DTC(s), {}", if s.milOn { "on" } else { "off" }, s.dtcCount, monitors(&s.monitors))))
        }
        Format::Monitors => Ok(Value::Text(monitors(&read_struct::<sys::libobd2_monitors_t>(raw, w)?))),
        Format::FuelSystem => {
            let s: sys::libobd2_fuel_system_status_t = read_struct(raw, w)?;
            let one = |b: u8| names(b, FUELSYS).join(", ");
            Ok(Value::Text(if s.fuelSystem2 == 0 {
                one(s.fuelSystem1)
            } else {
                format!("system 1: {}; system 2: {}", one(s.fuelSystem1), one(s.fuelSystem2))
            }))
        }
        Format::SecondaryAir => {
            let b = get::<1>(raw, 0, w)?[0];
            Ok(Value::Text(match b {
                0x01 => "upstream".into(),
                0x02 => "downstream".into(),
                0x04 => "off (outside air)".into(),
                0x08 => "pump on for diagnosis".into(),
                0 => "not commanded".into(),
                b => format!("bits {b:#04x}"),
            }))
        }
        Format::O2Present2Banks | Format::O2Present4Banks => {
            let b = get::<1>(raw, 0, w)?[0];
            let per_bank = if info.format == Format::O2Present2Banks { 4 } else { 2 };
            let list: Vec<String> = (0..8).filter(|i| b & (1 << i) != 0).map(|i| format!("B{}S{}", i / per_bank + 1, i % per_bank + 1)).collect();
            Ok(Value::Text(if list.is_empty() { "none".into() } else { list.join(" ") }))
        }
        Format::ObdStandard => Ok(Value::Text(obd_standard(get::<1>(raw, 0, w)?[0]))),
        Format::O2 => {
            let s: sys::libobd2_o2_sensor_t = read_struct(raw, w)?;
            Ok(Value::Text(if s.trimUsed {
                format!("{:.3} V, trim {:+.1} %", s.voltage, s.shortTermTrim)
            } else {
                format!("{:.3} V (not used for the trim)", s.voltage)
            }))
        }
        Format::WideV => {
            let s: sys::libobd2_o2_wide_voltage_t = read_struct(raw, w)?;
            Ok(Value::Text(format!("λ {:.3}, {:.3} V", s.lambda, s.voltage)))
        }
        Format::WideI => {
            let s: sys::libobd2_o2_wide_current_t = read_struct(raw, w)?;
            Ok(Value::Text(format!("λ {:.3}, {:.2} mA", s.lambda, s.current)))
        }
        Format::MaxValues => {
            let s: sys::libobd2_max_values_t = read_struct(raw, w)?;
            let v = |x: u32, unit: &str| if x == 0 { "default".to_string() } else { format!("{x} {unit}") };
            Ok(Value::Text(format!(
                "λ {}, O2 {}, O2 current {}, MAP {}",
                v(s.maxLambda as u32, ""),
                v(s.maxO2Voltage as u32, "V"),
                v(s.maxO2Current as u32, "mA"),
                v(s.maxMap as u32, "kPa")
            )))
        }
        Format::Nothing => Ok(Value::Text("done".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_covers_every_service() {
        assert_eq!(SIDS.len(), sys::libobd2_sid_t::OBD2_MAX_NUM_SERVICES as usize);
        for (i, s) in SIDS.iter().enumerate() {
            assert_eq!(s.sid as usize, i, "{} out of order", s.name);
        }
    }

    #[test]
    fn decodes_the_c_values() {
        let rpm = by_name("OBD_GET_ENGINE_RPM").unwrap();
        assert_eq!(decode(rpm, &750.25f32.to_ne_bytes()).unwrap(), Value::Number { value: 750.25, unit: "rpm" });
        let bits = by_name("OBD_GET_PIDS_SUPPORTED_01_20").unwrap();
        assert_eq!(decode(bits, &0x9818_0001u32.to_ne_bytes()).unwrap(), Value::Text("$01 $04 $05 $0C $0D $20".into()));
        let dtcs = by_name("OBD_GET_STORED_DTCS").unwrap();
        assert_eq!(decode(dtcs, &[0x01u16.to_ne_bytes(), 0x0420u16.to_ne_bytes()].concat()).unwrap(), Value::Text("P0001  P0420".into()));
        let o2 = by_name("OBD_GET_O2_SENSORS_PRESENT").unwrap();
        assert_eq!(decode(o2, &[0b0011_0011]).unwrap(), Value::Text("B1S1 B1S2 B2S1 B2S2".into()));
        assert!(decode(rpm, &[1, 2]).is_err(), "short answer");
    }
}
