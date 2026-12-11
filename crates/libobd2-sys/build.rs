//! Compiles libOBD2 (tester side) and its ECU simulator straight from the
//! submodule, then generates bindings for them.
//!
//! No `ports/*` file is compiled: every platform port defines the same
//! `UART_*` / `TMR_*` symbols, and the host app supplies its UART and timing
//! ops at run time instead (see `diag-core::line`).

use std::env;
use std::path::{Path, PathBuf};

const TESTER_SOURCES: &[&str] = &[
    "src/app/src/libobd2.c",
    "src/app/src/libobd2_init.c",
    "src/app/src/libobd2_requests.c",
    "src/datalink/common/datalink.c",
    "src/datalink/specific/iso9141/iso9141_init.c",
    "src/datalink/specific/iso9141/iso9141_send.c",
    "src/datalink/specific/iso9141/iso9141_recv.c",
];

const ECU_SOURCES: &[&str] = &[
    "ecu/app/ecu_libobd2.c",
    "ecu/datalink/common/ecu_datalink.c",
    "ecu/datalink/specific/iso9141/ecu_iso9141.c",
];

const INCLUDE_DIRS: &[&str] = &[
    "include",
    "src/app/inc",
    "src/datalink/common",
    "src/datalink/specific/iso9141",
    "src/datalink/specific/kwp2000",
    "src/utils/common",
    "ecu/app",
    "ecu/datalink/common",
    "ecu/datalink/specific/iso9141",
];

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = env::var_os("LIBOBD2_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest.join("../../vendor/libOBD2"));

    if !root.join("src/app/inc/libobd2.h").exists() {
        panic!(
            "libOBD2 sources not found at {}. Run `git submodule update --init` \
             or point LIBOBD2_DIR at a checkout.",
            root.display()
        );
    }

    let includes: Vec<PathBuf> = INCLUDE_DIRS.iter().map(|d| root.join(d)).collect();

    let p2_max_ms = match env::var("LIBOBD2_P2_MAX_MS") {
        Ok(v) => match v.trim().parse::<u32>() {
            Ok(ms) if ms > 0 => format!("({ms}U)"),
            _ => panic!("LIBOBD2_P2_MAX_MS must be a positive number of milliseconds, got {v:?}"),
        },
        Err(_) => "(100U)".to_string(),
    };

    let mut build = cc::Build::new();
    build
        .files(TESTER_SOURCES.iter().chain(ECU_SOURCES).map(|f| root.join(f)))
        .includes(&includes)
        .std("c11")
        .warnings(false)
        // The library asserts preconditions with assert(); an abort would take
        // the whole UI down, so keep them for debug builds only.
        .define("_DEFAULT_SOURCE", None)
        // libOBD2 relaxes P2max to 5 s unless LIBOBD2_STRICT_TIMING is set, and
        // the fault-code services ($03/$07/$0A) read until a P2 window passes in
        // silence, so every one of them took 5 s. ISO 9141-2 says 50 ms; the
        // rest is headroom for USB-serial latency.
        .define("P2_TIME_MAX", p2_max_ms.as_str());
    if env::var("PROFILE").as_deref() == Ok("release") {
        build.define("NDEBUG", None);
    }
    build.compile("obd2");

    for dir in ["src", "ecu", "include"] {
        rerun_tree(&root.join(dir));
    }
    println!("cargo:rerun-if-changed=wrapper.h");
    println!("cargo:rerun-if-env-changed=LIBOBD2_DIR");
    println!("cargo:rerun-if-env-changed=LIBOBD2_P2_MAX_MS");

    let mut bindings = bindgen::Builder::default()
        .header(manifest.join("wrapper.h").to_string_lossy())
        .allowlist_function("LibOBD2_.*|ECU_.*|ISO9141_(Connect|SendRequest|RecvResponse)|DL_.*")
        .allowlist_type("obd_.*|dataLink_if_t|iso9141_ctx_t|header_t|message_t|libobd2_.*")
        .allowlist_var("DIGITAL_MODE_.*|FAST_INIT_WAKEUP_.*|P[1-4]_(STAR_)?TIME_(MIN|MAX)")
        .rustified_enum("obd_uart_rx_status_t|obd_tmr_status_t")
        .constified_enum_module("libobd2_sid_t")
        .derive_default(true)
        .derive_debug(true)
        .layout_tests(true)
        .parse_callbacks(Box::new(bindgen::CargoCallbacks::new()));
    for inc in &includes {
        bindings = bindings.clang_arg(format!("-I{}", inc.display()));
    }
    bindings = bindings.clang_arg(format!("-DP2_TIME_MAX={p2_max_ms}"));

    bindings
        .generate()
        .expect("bindgen failed on libOBD2 headers")
        .write_to_file(PathBuf::from(env::var("OUT_DIR").unwrap()).join("bindings.rs"))
        .expect("could not write bindings");
}

fn rerun_tree(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rerun_tree(&path);
        } else if matches!(path.extension().and_then(|e| e.to_str()), Some("c" | "h")) {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
}
