//! Lists the serial ports the app offers, with hints. Opens nothing.
//! `cargo run -p diag-core --example ports`

fn main() {
    let ports = diag_core::line::serial_kline::list_ports();
    if ports.is_empty() {
        println!("no serial ports found");
    }
    for p in ports {
        println!("{}  [{:?}]", p.label(), p.kind);
        for n in p.notes() {
            println!("    {n}");
        }
    }
}
