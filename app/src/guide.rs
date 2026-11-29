//! Services guide: one entry per ISO 15031-5 service / PID, in the format of
//! the libOBD2 diagnostic quick reference (doc/quickref in libOBD2): function,
//! why we need it, role in the car, values, ideal range, meaning of the values,
//! with the quick reference's engine location map.
//!
//! The text is plain-text copies of `doc/quickref/entries/*.tex`; the maps are
//! cropped from `quickref_v1.pdf` or rendered from `fig/*.svg`.

use diag_core::backend::Service;
use slint::{Image, Rgb8Pixel, SharedPixelBuffer};

pub struct Entry {
    /// e.g. `PID $05`, `SID $09`.
    pub code: &'static str,
    /// The service the entry belongs to, e.g. `SID $01 · Current data`.
    pub group: &'static str,
    /// `Sensor` or `Function`, as in the quick reference.
    pub kind: &'static str,
    pub name: &'static str,
    /// libOBD2 `libobd2_sid_t` name(s).
    pub api: &'static str,
    pub function: &'static str,
    pub why: &'static str,
    pub role: &'static str,
    pub values: &'static str,
    pub ideal: &'static str,
    pub meaning: &'static str,
    /// "On your M52TU": whether the MS42 reports it. Empty when the entry has none.
    pub note: &'static str,
    /// Where the part sits in the car (PNG).
    pub map: &'static [u8],
    pub map_caption: &'static str,
    /// What the app requests for this entry. Empty: this libOBD2 build cannot read it yet.
    pub services: &'static [Service],
}

impl Entry {
    /// A value that changes while driving, worth graphing over time.
    pub fn graphable(&self) -> bool {
        !self.services.is_empty() && self.services.iter().all(|s| s.is_live())
    }
}

macro_rules! asset {
    ($name:literal) => {
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/guide/", $name))
    };
}

pub const ENTRIES: &[Entry] = &[
    Entry {
        code: "PID $05",
        group: "SID $01 · Current data",
        kind: "Sensor",
        name: "Engine coolant temperature",
        api: "OBD_GET_COOLANT_TEMP",
        function: "A thermistor (NTC) whose resistance falls as the coolant warms. The DME feeds it from \
            5 V through a resistor and reads the voltage across it.",
        why: "Engine temperature sets cold-start enrichment, idle speed, ignition timing and when \
            closed-loop fuel control and the OBD monitors may start.",
        role: "On M52TU / M54 it sits in the cylinder head under the intake manifold and also drives the \
            electrically heated map thermostat: the DME lets the engine run hot at part load and cools it \
            down at full load. The E39 / E46 cluster gauge is damped and stays in the middle from about \
            75 to 110 °C; this PID shows the real value.",
        values: "int16_t, °C, −40 to 215. Read once per second for a gauge.",
        ideal: "Warm engine 88–110 °C (part load near 105–110, full load near 90). Cold engine after a \
            night: within 3 °C of the intake air temperature (PID $0F).",
        meaning: "Stuck at −40: open circuit, plug off or broken wire.\n\
            Stuck at 215 or far too high on a cold engine: short circuit.\n\
            Below 80 after 15 minutes of driving: thermostat stuck open (P0128).\n\
            Above 115–120: overheating, check expansion tank, water pump (plastic impeller on M52 / M54), \
            radiator, viscous fan and auxiliary fan.",
        note: "",
        map: asset!("01_05_map.png"),
        map_caption: "Rear of the cylinder head, intake side, under the intake manifold",
        services: &[Service::CoolantTemp],
    },
    Entry {
        code: "PID $0C",
        group: "SID $01 · Current data",
        kind: "Sensor",
        name: "Engine speed (crankshaft position sensor)",
        api: "OBD_GET_ENGINE_RPM",
        function: "A Hall-effect sensor faces a steel wheel with 60 teeth, two of them missing. Each tooth \
            gives one pulse; the DME counts pulses per second for the engine speed and uses the gap to know \
            the crank angle.",
        why: "Without it the DME cannot time ignition or injection: the engine cranks but does not start. \
            The tiny speed changes between teeth are also how misfires are detected.",
        role: "M52TU / M54: at the rear of the engine block, reading the increment wheel near the flywheel. \
            A failing sensor typically cuts out when hot: stalling, no tachometer, no restart until it cools.",
        values: "float, rpm, 0 to 16383.75 (steps of 0.25). Read 5–10 times per second for a tachometer.",
        ideal: "Warm idle 700 ± 50 rpm (M54), cold start 900–1200 rpm falling over the first minute. \
            Rev limit about 6500 rpm.",
        meaning: "0 while cranking: crankshaft sensor or its wiring (P0335).\n\
            Idle hunting by more than 100 rpm or above 900 rpm warm: unmetered air (crankcase vent valve, \
            intake boot, vacuum hoses) or a sticking idle control valve.\n\
            Idle dipping below 600 rpm with AC on: idle control valve dirty.",
        note: "",
        map: asset!("01_0c_map.png"),
        map_caption: "Rear of the engine block, at the flywheel, intake side",
        services: &[],
    },
    Entry {
        code: "PID $0D",
        group: "SID $01 · Current data",
        kind: "Sensor",
        name: "Vehicle speed",
        api: "OBD_GET_VEHICLE_SPEED",
        function: "The road speed of the car. On the E46 the ABS / DSC computes it from the four wheel speed \
            sensors and sends it to the DME.",
        why: "Idle control, speed-dependent fuel cut, cruise control and the monitors (some only run at \
            speed) all use it.",
        role: "Each wheel has an active (Hall) sensor reading a toothed ring on the hub; the DSC module turns \
            the four signals into vehicle speed.",
        values: "uint8_t, km/h, 0–255. Read twice per second for a speedometer.",
        ideal: "Within 2–3 % of a GPS speed (the speedometer reads a little high by design).",
        meaning: "0 while driving: DSC / ABS fault or CAN problem (ABS and DSC lights on).\n\
            Erratic: one wheel speed sensor or its ring.",
        note: "Supported.",
        map: asset!("01_0d_map.png"),
        map_caption: "Wheel speed sensors at the four hubs, via the DSC",
        services: &[],
    },
    Entry {
        code: "PID $10",
        group: "SID $01 · Current data",
        kind: "Sensor",
        name: "Mass air flow (hot-film air mass meter)",
        api: "OBD_GET_MAF_FLOW_RATE",
        function: "A thin film is heated to a fixed temperature above the intake air. The more air flows \
            past, the more heating power it needs; the electronics turn that power into grams of air per second.",
        why: "On M52 / M54 the air mass is the main load signal: the DME calculates the injected fuel from \
            it. A wrong air mass means a wrong mixture.",
        role: "Between the air filter housing and the rubber intake boot. Air entering after it (cracked \
            boot, crankcase vent valve, DISA valve seal) is unmetered and makes the engine run lean.",
        values: "float, g/s, 0 to 655.35.",
        ideal: "Warm idle about 3.5–5 g/s. Full throttle near the rev limit about 150 g/s (M54B25, 192 hp) \
            and 180 g/s (M54B30, 231 hp). Rule of thumb: power in hp ≈ 1.25 × peak g/s.",
        meaning: "Too low at full throttle (under 80 % of the above) with positive fuel trims: aged or dirty HFM.\n\
            Normal reading but positive trims at idle that improve with revs: air leak after the HFM.\n\
            Drop-outs to 0 or spikes: plug or wiring (P0100–P0103).",
        note: "",
        map: asset!("01_10_map.png"),
        map_caption: "Front left: air filter box, air mass meter, intake boot, throttle",
        services: &[],
    },
    Entry {
        code: "SID $09",
        group: "SID $09 · Vehicle information",
        kind: "Function",
        name: "Vehicle information (VIN, calibration)",
        api: "OBD_GET_VIN, OBD_GET_CALID, OBD_GET_CVN, OBD_GET_IPT",
        function: "The VIN, the software (calibration) IDs and their checksums (CVN), and the in-use \
            performance counters.",
        why: "Identifies the car and its software: a changed CVN means modified (tuned) software.",
        role: "Stored in the DME.",
        values: "VIN char[20] (last 17 characters); CALID 16 characters each; CVN 4 bytes each; IPT 16 counters.",
        ideal: "VIN matches the car.",
        meaning: "",
        note: "Usually not supported: SID $09 became mandatory later. The VIN is in the BMW-specific memory.",
        map: asset!("09_map.png"),
        map_caption: "Stored in the DME",
        services: &[Service::Vin, Service::CalId],
    },
];

/// Decodes an embedded PNG. The assets are ours, so a bad one is a build mistake.
pub fn image(png: &[u8]) -> Image {
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .expect("embedded guide image is a valid PNG")
        .into_rgb8();
    let buf = SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(img.as_raw(), img.width(), img.height());
    Image::from_rgb8(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_image_decodes() {
        for e in ENTRIES {
            assert!(image(e.map).size().width > 0, "{}", e.code);
        }
    }

    #[test]
    fn only_live_values_graph() {
        for e in ENTRIES {
            if e.graphable() {
                assert!(e.services.iter().all(|s| s.is_live()), "{}", e.code);
            }
        }
        assert!(!ENTRIES.iter().find(|e| e.code == "SID $09").unwrap().graphable());
    }
}
