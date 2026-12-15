//! Scripted UI tour for screenshots and smoke testing (dev only).
//! Connects to the virtual ECU, walks through every workspace and page,
//! stores a fault code in the simulator, writes `<dir>/<n>-<page>.ppm`.

use crate::{AppState, AppWindow, Workspace};
use slint::{ComponentHandle, Model, Timer, TimerMode};
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

/// (seconds after start, action)
enum Step {
    Ui(fn(&AppState)),
    Shot(&'static str),
    Quit,
}

pub fn start_tour(ui: &AppWindow, dir: PathBuf) -> Timer {
    let _ = std::fs::create_dir_all(&dir);
    let script: Vec<(f64, Step)> = vec![
        // Check the fault memory every 5 s so the tour sees a new code quickly.
        (0.2, Step::Ui(|s| {
            s.set_set_dtc_period_index(0);
            s.invoke_settings_changed();
        })),
        (0.5, Step::Shot("normal-connection-idle")),
        (0.55, Step::Ui(|s| {
            s.set_page(12);
            s.set_profile_index(s.get_profiles().iter().position(|name|name.contains("E46 320Ci")).unwrap() as i32);
            s.set_car_name("My 320Ci".into());
            s.invoke_edit_garage(-1);
        })),
        (0.75, Step::Shot("garage")),
        (0.8, Step::Ui(|s| {
            s.set_page(0);
            s.invoke_connect();
        })),
        (1.2, Step::Shot("normal-connecting")),
        (7.5, Step::Shot("engine-overview")),
        (7.7, Step::Ui(|s| s.invoke_select_workspace(Workspace::Gauges))),
        (11.0, Step::Shot("gauges")),
        (11.1, Step::Ui(|s| s.invoke_sim_add_dtc("P0420".into()))),
        (17.5, Step::Shot("gauges-new-fault-code")),
        (17.6, Step::Ui(|s| {
            s.invoke_select_workspace(Workspace::Normal);
            s.set_page(7);
        })),
        (18.0, Step::Shot("normal-fault-codes")),
        (18.1, Step::Ui(|s| s.invoke_toggle_notices())),
        (18.5, Step::Shot("notifications")),
        (18.6, Step::Ui(|s| {
            s.invoke_toggle_notices();
            s.set_page(2);
        })),
        (19.0, Step::Shot("normal-live")),
        (19.1, Step::Ui(|s| {
            s.invoke_select_workspace(Workspace::Advanced);
            s.set_page(8);
            s.set_console_service_index(0);
            s.invoke_console_send();
        })),
        (21.5, Step::Shot("advanced-modes-console")),
        (21.6, Step::Ui(|s| s.set_page(3))),
        (22.0, Step::Shot("advanced-bus")),
        (22.1, Step::Ui(|s| s.set_page(4))),
        (22.5, Step::Shot("advanced-simulator")),
        (22.6, Step::Ui(|s| s.set_page(9))),
        (23.0, Step::Shot("settings")),
        (23.1, Step::Ui(|s| s.set_page(5))),
        (23.5, Step::Shot("about")),
        // Services guide (cards in assets/guide/entries.txt order): read the coolant (7), rpm (14), the stored
        // codes (171) and the VIN (258), graph the coolant.
        (23.6, Step::Ui(|s| s.set_page(10))),
        (24.0, Step::Shot("guide-open")),
        (24.1, Step::Ui(|s| {
            s.invoke_guide_toggle_group("SID $01 · Current data".into());
            s.invoke_guide_read(0); // PID $00: the decoded "PIDs supported" list
            s.invoke_guide_read(7);
            s.invoke_guide_read(14); // PID $0C, through the generic libOBD2 path
            s.invoke_guide_read(171);
            s.invoke_guide_read(258);
            s.invoke_guide_graph(7);
        })),
        (29.0, Step::Shot("guide")),
        (29.1, Step::Ui(|s| {
            s.set_guide_filter(4); // on the car
            s.invoke_guide_collapse_all(false);
        })),
        (29.5, Step::Shot("guide-on-the-car")),
        (29.6, Step::Ui(|s| {
            s.set_guide_filter(2);
            s.invoke_guide_collapse_all(true);
        })),
        (30.0, Step::Shot("guide-not-supported")),
        (30.2, Step::Ui(|s| {
            s.invoke_guide_graph(7);
            s.invoke_select_workspace(Workspace::Normal);
            s.set_page(11);
            s.set_view_index(11);
        })),
        (34.5, Step::Shot("symptom")),
        (34.6, Step::Ui(|s| s.set_view_index(2))),
        (39.0, Step::Shot("fuel-mixture")),
        (39.2, Step::Ui(|s| s.invoke_disconnect())),
        (40.5, Step::Ui(|s| {
            s.set_page(12);
            s.invoke_edit_garage(0);
            assert!(s.get_vin().is_empty() && s.get_dtcs().row_count() == 0);
            assert!(s.get_measurements().row_count() == 0 && !s.get_coolant_valid());
        })),
        (40.8, Step::Quit),
    ];
    let weak = ui.as_weak();
    let start = std::time::Instant::now();
    let mut next = 0;
    let mut shots = 0;
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(50), move || {
        let Some(ui) = weak.upgrade() else { return };
        while next < script.len() && start.elapsed().as_secs_f64() >= script[next].0 {
            match &script[next].1 {
                Step::Ui(f) => f(&ui.global::<AppState>()),
                Step::Shot(name) => {
                    shots += 1;
                    let path = dir.join(format!("{shots:02}-{name}.ppm"));
                    match ui.window().take_snapshot() {
                        Ok(img) => {
                            let mut out = Vec::with_capacity(img.as_bytes().len());
                            write!(out, "P6\n{} {}\n255\n", img.width(), img.height()).unwrap();
                            for px in img.as_bytes().chunks_exact(4) {
                                out.extend_from_slice(&px[..3]);
                            }
                            let _ = std::fs::write(&path, out);
                            eprintln!("snapshot: {}", path.display());
                        }
                        Err(e) => eprintln!("snapshot failed: {e}"),
                    }
                }
                Step::Quit => {
                    let _ = slint::quit_event_loop();
                }
            }
            next += 1;
        }
    });
    timer
}
