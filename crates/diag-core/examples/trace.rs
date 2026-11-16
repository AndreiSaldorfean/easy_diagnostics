//! Prints the bus traffic of one session against the virtual ECU.
//! `cargo run -p diag-core --example trace`
use diag_core::backend::{self, BackendConfig, Protocol, Service};
use std::sync::Arc;

fn main() {
    let mut b = backend::open(&BackendConfig::Virtual { echo: std::env::var_os("ECHO").is_some() }).unwrap();
    b.set_frame_tap(Some(Arc::new(|e| {
        println!("{:>8.1} ms  {:?}  {:02X}{}", e.at.as_secs_f64() * 1e3, e.dir, e.byte,
                 e.error.map(|x| format!(" ({x:?})")).unwrap_or_default())
    })));
    println!("connect: {:?}", b.connect(Protocol::Iso9141));
    for s in Service::ALL {
        println!("{s}: {:?}", b.request(s));
    }
}
