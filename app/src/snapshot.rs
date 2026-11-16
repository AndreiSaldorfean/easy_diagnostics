//! Scripted UI tour for screenshots and smoke testing (dev only).
//! Connects to the virtual ECU, visits every page, writes `<dir>/<n>-<page>.ppm`.

use crate::{AppState, AppWindow};
use slint::{ComponentHandle, Timer, TimerMode};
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
        (0.5, Step::Shot("connection-idle")),
        (0.6, Step::Ui(|s| s.invoke_connect())),
        (1.2, Step::Shot("connection-connecting")),
        (5.0, Step::Ui(|s| s.set_page(1))),
        (5.3, Step::Shot("vehicle")),
        (5.4, Step::Ui(|s| {
            s.set_live_period_index(0);
            s.set_page(2);
            s.invoke_toggle_live();
        })),
        (14.0, Step::Shot("live")),
        (14.1, Step::Ui(|s| s.set_page(3))),
        (14.4, Step::Shot("bus")),
        (14.5, Step::Ui(|s| s.set_page(4))),
        (14.8, Step::Shot("simulator")),
        (14.9, Step::Ui(|s| s.set_page(0))),
        (15.2, Step::Shot("connection-connected")),
        (15.3, Step::Ui(|s| s.set_page(5))),
        (15.6, Step::Shot("about")),
        (15.7, Step::Ui(|s| s.invoke_disconnect())),
        (16.5, Step::Ui(|s| {
            s.set_page(0);
            s.set_backend_index(1);
            s.invoke_refresh_ports();
        })),
        (17.0, Step::Shot("connection-usb-serial")),
        (17.2, Step::Quit),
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
