//! Engine views use logical measurements. Only the provider knows the OBD2 PIDs.
use crate::guide;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Deserialize)]
pub struct Profiles {
    pub vehicles: BTreeMap<String, VehicleProfile>,
    pub engines: BTreeMap<String, EngineProfile>,
    pub ecus: BTreeMap<String, EcuProfile>,
}
#[derive(Deserialize)]
pub struct VehicleProfile {
    pub name: String,
    pub engine: String,
}
#[derive(Deserialize)]
pub struct EngineProfile {
    pub name: String,
    pub ecu: String,
    #[serde(default)]
    pub e46_guide: bool,
}
#[derive(Deserialize)]
pub struct EcuProfile {
    pub name: String,
    pub provider: MeasurementProvider,
}

impl Profiles {
    pub fn load() -> Self {
        let p: Self =
            toml::from_str(include_str!(concat!(env!("OUT_DIR"), "/profiles.toml"))).unwrap();
        for v in p.vehicles.values() {
            assert!(p.ecus.contains_key(&p.engines[&v.engine].ecu));
        }
        p
    }
    pub fn resolve(&self, id: &str) -> (&VehicleProfile, &EngineProfile, &EcuProfile) {
        let v = &self.vehicles[id];
        let engine = &self.engines[&v.engine];
        (v, engine, &self.ecus[&engine.ecu])
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Car {
    pub name: String,
    pub profile: String,
}
#[derive(Serialize, Deserialize, Default, Clone)]
pub struct Garage {
    pub cars: Vec<Car>,
    pub selected: usize,
}
impl Garage {
    pub fn restore(text: &str, p: &Profiles) -> Self {
        let mut g: Self = toml::from_str(text).unwrap_or_default();
        for car in &mut g.cars {
            if !p.vehicles.contains_key(&car.profile) {
                car.profile = "generic".into();
            }
        }
        if g.cars.is_empty() || g.selected >= g.cars.len() {
            g.selected = 0;
        }
        if g.cars.is_empty() {
            g.add("My car", "generic");
        }
        g
    }
    pub fn add(&mut self, name: &str, id: &str) {
        self.selected = self.cars.len();
        self.cars.push(Car {
            name: name.into(),
            profile: id.into(),
        });
    }
    pub fn remove(&mut self) {
        self.cars.remove(self.selected);
        if self.cars.is_empty() {
            self.add("My car", "generic");
        }
        self.selected = self.selected.min(self.cars.len() - 1);
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MeasurementProvider {
    Obd2,
}

macro_rules! readings {
    ($($id:ident: $pid:literal, $label:literal, $help:literal;)*) => {
        #[derive(Clone,Copy,Debug,PartialEq,Eq)]
        pub enum MeasurementId { $($id),* }
        impl MeasurementId {
            pub fn text(self)->(&'static str,&'static str){
                match self {$(Self::$id=>($label,$help)),*}
            }
        }
        impl MeasurementProvider {
            pub fn entry(self,m:MeasurementId)->usize {
                let pid=match self { Self::Obd2=>match m {$(MeasurementId::$id=>$pid),*} };
                let code=format!("PID ${pid:02X}");
                guide::entries().iter().position(|e|e.code==code).expect("catalog PID missing")
            }
        }
    }
}
readings! {
    Rpm: 0x0C,"Engine speed","Crankshaft revolutions per minute.";
    Load: 0x04,"Calculated load","How much of the available engine capacity is being used.";
    Speed: 0x0D,"Road speed","Vehicle speed reported by the engine computer.";
    Runtime: 0x1F,"Run time","Time since the engine started.";
    Air: 0x10,"Air flow","Mass of air entering the engine per second.";
    Pressure: 0x0B,"Manifold pressure","Absolute air pressure in the intake manifold.";
    Intake: 0x0F,"Intake temperature","Temperature of the incoming air.";
    Throttle: 0x11,"Throttle position","Opening reported by the throttle sensor.";
    Short1: 0x06,"Short trim · bank 1","Immediate fuel correction. Positive means fuel is added.";
    Long1: 0x07,"Long trim · bank 1","Learned fuel correction on bank 1.";
    Short2: 0x08,"Short trim · bank 2","Immediate fuel correction on the second bank.";
    Long2: 0x09,"Long trim · bank 2","Learned fuel correction on bank 2.";
    Fuel: 0x0A,"Fuel pressure","Fuel supply pressure relative to atmospheric pressure.";
    Loop: 0x03,"Fuel control","Closed loop means exhaust feedback is being used.";
    Timing: 0x0E,"Timing advance","Spark timing relative to top dead centre.";
    Coolant: 0x05,"Coolant","Temperature reported by the coolant sensor.";
    Oil: 0x5C,"Engine oil","Temperature reported by the oil sensor.";
    Oxy1: 0x14,"Oxygen sensor 1","Exhaust oxygen feedback from sensor 1.";
    Oxy2: 0x15,"Oxygen sensor 2","Exhaust oxygen feedback from sensor 2.";
    Catalyst: 0x3C,"Catalyst temperature","Temperature at bank 1, sensor 1.";
    Egr: 0x2C,"EGR command","Requested exhaust gas recirculation.";
    Evap: 0x2E,"Purge command","Requested fuel vapour purge.";
    Volts: 0x42,"Module voltage","Supply voltage measured by the engine computer.";
}
use MeasurementId::*;

pub struct EngineSystem {
    pub title: &'static str,
    pub hint: &'static str,
    pub readings: &'static [MeasurementId],
    codes: &'static str,
}
impl EngineSystem {
    pub fn related(&self, code: &str) -> bool {
        self.codes == "*" || self.codes.split_whitespace().any(|c| c == code)
    }
}
macro_rules! views {
    ($($title:literal,$hint:literal,[$($id:ident),*],$codes:literal;)*)=>{
        pub const VIEWS:&[EngineSystem]=&[$(EngineSystem{title:$title,hint:$hint,readings:&[$($id),*],codes:$codes}),*];
    }
}
pub const SYSTEM_COUNT: usize = 7;
views! {
    "General status","Compare speed and load with the current operating conditions.",[Rpm,Load,Speed,Runtime,Coolant],"P0500 P0505 P0600";
    "Air intake","Compare incoming air with throttle opening and engine speed.",[Air,Pressure,Intake,Throttle,Rpm],"P0100 P0101 P0110 P0120 P0505";
    "Fuel mixture","Compare short and long corrections on each available bank.",[Short1,Long1,Short2,Long2,Fuel,Loop],"P0171 P0172 P0174 P0175";
    "Ignition","Look for misfire codes alongside changes in speed and timing.",[Timing,Rpm,Load],"P0300 P0301 P0302 P0303 P0304 P0305 P0306 P0307 P0308 P0325 P0335 P0340";
    "Cooling","Follow temperature changes over the engine run time.",[Coolant,Oil,Runtime],"P0115 P0116 P0117 P0118 P0128 P0217";
    "Emissions","Compare oxygen feedback with catalyst and purge data.",[Oxy1,Oxy2,Catalyst,Egr,Evap],"P0130 P0133 P0400 P0420 P0430 P0440 P0442 P0455";
    "Electrical","Compare supply voltage and engine speed.",[Volts,Rpm],"P0562 P0563";
    "Rough idle","Look for uneven speed and differences in fuel correction between banks.",[Rpm,Air,Short1,Short2,Long1,Long2],"P0505 P0101 P0171 P0174 P0300 P0301 P0302 P0303 P0304 P0305 P0306";
    "High fuel use","Check warm-up and fuel control before comparing learned corrections.",[Coolant,Loop,Long1,Long2,Oxy1],"P0128 P0130 P0171 P0172 P0174 P0175";
    "Loss of power","Compare load with throttle opening and air flow. Review related codes.",[Rpm,Load,Throttle,Air,Pressure],"P0100 P0101 P0120 P0300 P0420";
    "Overheating","Review coolant history and sensor faults. A reading alone cannot identify the cause.",[Coolant,Runtime,Oil],"P0115 P0116 P0117 P0118 P0217";
    "Check engine light","Review all reported codes. A code describes a condition, not a confirmed failed part.",[Rpm,Coolant,Load,Volts],"*";
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profiles_and_views() {
        let mut p = Profiles::load();
        assert!(p.resolve("e46-320ci").1.e46_guide);
        assert!(!p.resolve("generic").1.e46_guide);
        p.vehicles.insert(
            "test".into(),
            toml::from_str("name='Example'\nengine='generic'").unwrap(),
        );
        for v in VIEWS {
            for &m in v.readings {
                let _ = p.resolve("test").2.provider.entry(m);
            }
        }
        assert!(VIEWS[4].related("P0217"));
        assert!(!VIEWS[4].related("P0420"));
    }
    #[test]
    fn garage_roundtrip() {
        let p = Profiles::load();
        let mut g = Garage::restore("", &p);
        g.add("BMW", "e46-320ci");
        let mut g = Garage::restore(&toml::to_string(&g).unwrap(), &p);
        assert_eq!(g.cars[g.selected].profile, "e46-320ci");
        g.remove();
        assert_eq!(g.cars[g.selected].profile, "generic");
    }
}
