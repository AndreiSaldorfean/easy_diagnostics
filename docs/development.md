# Development and hardware

## USB serial K-line cables

Pick **USB serial K-line**, choose the port (the list shows the chip, e.g.
`/dev/ttyUSB0 · FTDI FT232R (0403:6001)`, and refreshes when you plug cables in or
out) and press **Connect**. The driver works like libOBD2's `ports/host_serial`
port: 10400 baud 8N1, 5-baud init by serial BREAK, K-line echo dropped after a
5 ms settle, and low-latency mode on Linux so FTDI chips don't hold bytes for
16 ms. If the cable is unplugged mid-session the app says so and goes offline.

Your user needs access to the port (on most distros, the `dialout` group); the
app warns when it can't open the selected port. To see what it detects:
`cargo run -p diag-core --example ports`.

## How it fits together

```
 Slint UI (app/)                       never blocks, never knows the port
   │  Command / Event channels
 Session (diag-core)                   one worker thread per backend
   │  dyn DiagBackend
   ├─ LocalLibBackend ── libOBD2 (C, in-process) ── trampoline ops ── dyn LineDriver
   │                                                                  ├─ VirtualDuplex ⇄ VirtualEcu (libOBD2 ecu/ on a thread)
   │                                                                  └─ SerialKLine (USB serial K-line: FTDI / CH340 / CP210x / PL2303)
   └─ AdapterBackend ── bridge protocol (COBS + CRC16) ── ByteStream ── STM32 / ESP32 running libOBD2
```

- **libOBD2 ports pick UART/timer at compile time**, so the host app links *no*
  `ports/*` code. It gives libOBD2 one set of `extern "C"` trampolines
  (`crates/diag-core/src/line/ffi.rs`) that route to whichever `LineDriver` you
  chose at run time. A new transport only has to implement `LineDriver`.
- **Adapters** that run libOBD2 themselves speak the bridge protocol documented in
  `crates/diag-core/src/bridge.rs`. `adapter::serve` is the reference
  implementation of the adapter side; the tests run it over the virtual ECU.
- The **bus monitor** works the same for every backend: local links tap the
  trampolines, adapters stream `FRAME_TAP` messages.

| Crate | What |
|---|---|
| `crates/libobd2-sys` | Compiles libOBD2 + its ECU simulator from `vendor/libOBD2` with `cc`, bindings via `bindgen` |
| `crates/diag-core` | `DiagBackend`, line drivers, virtual ECU, bridge protocol, `Session` |
| `app` | Slint UI (`app/ui/*.slint`) and the controller (`app/src`) |

## Tests

```bash
cargo test --workspace
```

`crates/diag-core/tests/backends.rs` runs one behaviour suite against every
backend: the virtual line (with and without K-line echo) and an adapter whose far
end serves the virtual ECU. With hardware attached:

```bash
DIAG_TEST_SERIAL=/dev/ttyUSB0  cargo test -p diag-core --test backends hardware_serial_kline
DIAG_TEST_ADAPTER=/dev/ttyACM0 cargo test -p diag-core --test backends hardware_adapter
```

`EASYDIAG_SNAPSHOT_DIR=/some/dir cargo run -p easy-diagnostics` runs a scripted
tour against the virtual ECU and saves a screenshot (PPM) of every page.

## Adding a vehicle profile

The build bundles the TOML files in `app/profiles`. A saved car links a nickname to a vehicle ID. The vehicle points to an engine, and the engine selects an ECU. Files with the same stem in the same category share an ID across makes, so use globally unique, stable stems. Reuse an existing engine or ECU by referencing its ID.

For a new OBD2 combination, create these three files under `app/profiles/example/`. The names below are placeholders.

```toml
# vehicles/example-2000.toml
name = "2000 Example 2.0"
engine = "example-20"
```

```toml
# engines/example-20.toml
name = "Example 2.0"
ecu = "example-controller"
```

```toml
# ecus/example-controller.toml
name = "Example controller"
provider = "obd2"
```

Run `cargo test --workspace --locked` to validate references and rebuild with `cargo run --locked -p easy-diagnostics`. Select the new profile in **Normal → My garage**. The existing dashboards work without UI changes. Leave `e46_guide` unset for other engines. This flag opts into the bundled BMW reference examples and diagrams. The generic profile is the fallback if a saved vehicle ID disappears.

The garage is stored next to the settings file in `settings.garage.toml` by default. Switching cars requires disconnection and clears readings, faults and history. Selecting a profile never changes the physical connection or asserts that the attached ECU matches it.

### Measurements and validation

The catalog maps measurements to current-data PIDs through the OBD2 provider. System and symptom views share measurements and match fault codes explicitly. The controller resolves the guide entry, checks backend capabilities and ECU support, and sends a deduplicated list to the existing session. A refusal removes that reading for the connection. DS2, KWP2000 and additional control units need their own providers and transport support.

Run the desktop tour with `EASYDIAG_SNAPSHOT_DIR=$(mktemp -d) target/debug/easy-diagnostics` after a debug build. Check the garage, engine overview, symptom and fuel-mixture screenshots. The virtual ECU can advertise a PID and still refuse the read, as observed with bank 1 short-term trim. Bank 2 trim and RPM vary in the simulator.

Physical verification remains open. On the MS42, select the BMW profile, connect through the existing cable backend over ISO 9141-2, compare supported readings against individual guide reads, and confirm the bus stops requesting dashboard data when leaving the view. Repeat with a generic profile and check that BMW diagrams are absent.
