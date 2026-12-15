use super::*;
use catalog::{Garage, Profiles, VIEWS};

pub struct Dashboard {
    profiles: Profiles,
    garage: Garage,
    pub active: Option<usize>,
    history: BTreeMap<usize, (history::History, f64)>,
}
fn path() -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("EASYDIAG_SNAPSHOT_DIR") {
        return std::path::PathBuf::from(dir).join("garage.toml");
    }
    Settings::path().with_extension("garage.toml")
}
fn strings(data: impl Iterator<Item = String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        data.map(SharedString::from).collect::<Vec<_>>(),
    ))
}
impl Dashboard {
    pub fn new() -> Self {
        let profiles = Profiles::load();
        let garage = Garage::restore(
            &std::fs::read_to_string(path()).unwrap_or_default(),
            &profiles,
        );
        Self {
            profiles,
            garage,
            active: None,
            history: BTreeMap::new(),
        }
    }
    fn profile(
        &self,
    ) -> (
        &catalog::VehicleProfile,
        &catalog::EngineProfile,
        &catalog::EcuProfile,
    ) {
        self.profiles
            .resolve(&self.garage.cars[self.garage.selected].profile)
    }
    pub fn bmw(&self) -> bool {
        self.profile().1.e46_guide
    }
    pub fn indices(&self, view: usize) -> impl Iterator<Item = usize> {
        let provider = self.profile().2.provider;
        VIEWS[view].readings.iter().map(move |&m| provider.entry(m))
    }
    pub fn sample(&mut self, i: usize, t: f64, v: f64) {
        if self.active.is_some_and(|a| self.indices(a).any(|j| j == i)) {
            let (h, last) = self
                .history
                .entry(i)
                .or_insert_with(|| (history::History::new(120.), t));
            h.push(t, v);
            *last = t;
        }
    }
}
impl Controller {
    pub fn show_garage(&self) {
        let d = &self.dashboard;
        let (vehicle, engine, ecu) = d.profile();
        self.with_state(|s| {
            s.set_cars(strings(d.garage.cars.iter().map(|c| c.name.clone())));
            s.set_car_index(d.garage.selected as i32);
            s.set_profiles(strings(
                d.profiles.vehicles.values().map(|v| v.name.clone()),
            ));
            s.set_car_detail(
                format!("{}  ·  {}  ·  {}", vehicle.name, engine.name, ecu.name).into(),
            );
            s.set_view_titles(strings(VIEWS.iter().map(|v| v.title.to_string())));
            s.set_system_count(catalog::SYSTEM_COUNT as i32);
        });
    }
    pub fn edit_garage(&mut self, action: i32) {
        let Some(ui) = self.ui.upgrade() else { return };
        let s = ui.global::<AppState>();
        if self.connected || s.get_busy() {
            return;
        }
        let mut g = self.dashboard.garage.clone();
        match action {
            -2 => g.remove(),
            -1 => {
                let Some((id, v)) = self
                    .dashboard
                    .profiles
                    .vehicles
                    .iter()
                    .nth(s.get_profile_index() as usize)
                else {
                    return;
                };
                let name = s.get_car_name();
                g.add(
                    if name.trim().is_empty() {
                        &v.name
                    } else {
                        name.trim()
                    },
                    id,
                );
            }
            n if (n as usize) < g.cars.len() => g.selected = n as usize,
            _ => return,
        }
        let file = path();
        let save = std::fs::create_dir_all(file.parent().unwrap())
            .and_then(|_| std::fs::write(&file, toml::to_string(&g).unwrap()));
        if let Err(e) = save {
            self.notify(Level::Error, "Garage could not be saved", &e.to_string());
            return;
        }
        self.dashboard.garage = g;
        s.set_car_name("".into());
        self.reset_car();
        self.show_garage();
        self.clear_notices();
        self.clear_bus();
        self.console.set_vec(vec![]);
        self.clear_log();
    }
    pub fn reset_car(&mut self) {
        self.dashboard.history.clear();
        self.dashboard.active = None;
        self.car_support = None;
        self.dtcs.set_vec(vec![]);
        self.dtc_first_seen.clear();
        self.dtc_new.clear();
        self.clear_history();
        self.graph_hist.clear();
        self.live_arrivals.clear();
        for rt in &mut self.guide_rt {
            *rt = GuideRuntime::default();
        }
        self.with_state(|s| {
            s.set_vin("".into());
            s.set_calid("".into());
            s.set_dtc_last_check("".into());
            s.set_coolant_valid(false);
            s.set_coolant(0.);
            s.set_live_rate("".into());
            s.set_measurements(Default::default());
            s.set_related("".into());
            s.set_view_index(-1);
            s.set_location(-1);
        });
        self.build_guide();
        self.render_dashboard();
    }
    pub fn dashboard_services(&self) -> Vec<Service> {
        let mut services = vec![];
        if let Some(view) = self.dashboard.active {
            for i in self.dashboard.indices(view) {
                let st = self.guide_status(i);
                if st.supported && st.readable {
                    if let Some(s) = guide::entries()[i].service() {
                        if !services.contains(&s) {
                            services.push(s);
                        }
                    }
                }
            }
        }
        services
    }
    pub fn sync_dashboard(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let s = ui.global::<AppState>();
        let view = s.get_view_index() as usize;
        let active = (self.connected && s.get_page() == 11 && view < VIEWS.len()).then_some(view);
        let stop_live = self.live_page && !matches!(s.get_page(), 2 | 6);
        let stop_graph = self.graph.is_some() && s.get_page() != 10;
        if stop_live {
            self.live_page = false;
        }
        if stop_graph {
            self.graph = None;
            self.refresh_guide();
        }
        if active != self.dashboard.active || stop_live || stop_graph {
            self.dashboard.active = active;
            self.dashboard.history.clear();
            if let Some(view) = active {
                for i in self.dashboard.indices(view) {
                    self.guide_rt[i].value.clear();
                    self.guide_rt[i].value_at.clear();
                }
            }
            s.set_location(-1);
            self.render_dashboard();
            if self.connected {
                self.apply_polling();
            }
        }
    }
    pub fn render_dashboard(&self) {
        let d = &self.dashboard;
        self.with_state(|s| {
            if d.active.is_none() {
                s.set_view_counts(strings((0..VIEWS.len()).map(|v| {
                    let count = d
                        .indices(v)
                        .filter(|&i| {
                            let st = self.guide_status(i);
                            st.supported && st.readable
                        })
                        .count();
                    if !self.connected {
                        "Offline".into()
                    } else if self.car_support.is_none() {
                        "Unknown".into()
                    } else {
                        format!("{count} available")
                    }
                })));
            }
            let Some(view) = d.active else { return };
            let v = &VIEWS[view];
            s.set_view_hint(v.hint.into());
            s.set_related(
                self.dtcs
                    .iter()
                    .filter(|r| v.related(&r.code))
                    .map(|r| format!("{} · {} · {}", r.code, r.status, r.description))
                    .collect::<Vec<_>>()
                    .join("\n")
                    .into(),
            );
            let rows = d
                .indices(view)
                .zip(v.readings)
                .map(|(i, m)| {
                    let st = self.guide_status(i);
                    let rt = &self.guide_rt[i];
                    let (title, help) = m.text();
                    let value = if !st.readable || !st.lib {
                        "Unavailable"
                    } else if st.car == Some(false) {
                        "Unsupported"
                    } else if st.car.is_none() {
                        "Unknown support"
                    } else if rt.failed.is_some() {
                        "Read failed"
                    } else if rt.value.is_empty() {
                        "Waiting…"
                    } else {
                        &rt.value
                    };
                    let (line, area) = d
                        .history
                        .get(&i)
                        .map(|(h, t)| h.paths(*t))
                        .unwrap_or_default();
                    let map = self.guide_maps[i].as_ref().filter(|_| d.bmw());
                    MeasurementRow {
                        title: title.into(),
                        help: help.into(),
                        value: value.into(),
                        line: line.into(),
                        area: area.into(),
                        has_map: map.is_some(),
                        map: map.cloned().unwrap_or_default(),
                        reference: if d.bmw() {
                            guide::entries()[i].ideal.as_str().into()
                        } else {
                            Default::default()
                        },
                    }
                })
                .collect::<Vec<_>>();
            s.set_measurements(ModelRc::new(VecModel::from(rows)));
        });
    }
}
