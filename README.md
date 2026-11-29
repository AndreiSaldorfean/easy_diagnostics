# easy_diagnostics

A modern desktop diagnostics app for **OBD2** and **BMW DS2**, built on
[libOBD2](https://github.com/AndreiSaldorfean/libOBD2). Rust + [Slint](https://slint.dev).

> Status: OBD2 over ISO 9141-2 works end to end against libOBD2's ECU simulator
> (VIN, calibration ID, live coolant temperature, fault-memory watch, bus monitor).
> DS2 is next.

## Workspaces

Pick one at the top right (or **View** menu, Ctrl+1/2/3). Each step down shows more:

| Workspace | What you get |
|---|---|
| **Gauges** | Everything important on one screen: coolant gauge and history, check-engine lamp with the stored codes, VIN, link and poll rate. Live data starts by itself. |
| **Normal** | Connection, vehicle info, live data, fault codes. |
| **Advanced** | Adds diagnostic modes and a request console, the bus monitor and the ECU simulator, plus line options (K-line echo). |

**Fault-memory watch:** on connect the app reads the ECU's fault codes once (the
baseline), then checks again in the background (every 15 s by default). Any code
that appears afterwards raises a notification (bell + pop-up) in every workspace.
Real ECUs need libOBD2 support for OBD2 modes $03/$04/$07 (and the DS2 fault
memory), which is next on the roadmap; until then the watch runs against the
simulated ECU, and an adapter can serve it through the bridge's `READ_DTCS` /
`CLEAR_DTCS` messages. Settings (**Settings → Preferences**, Ctrl+,) are saved to
`~/.config/easy-diagnostics/settings.conf`.

## Run it

```bash
git clone --recurse-submodules <this repo>   # or: git submodule update --init vendor/libOBD2
cargo run --release -p easy-diagnostics
```

Pick **Virtual K-line** and press **Connect**. No hardware needed: libOBD2's ECU
simulator answers on the far end of an in-memory K-line, with real ISO 9141
timing (the 5-baud init takes ~2.5 s, like on a car). Use the **ECU simulator**
page to change what the ECU reports or to inject line faults.

Build needs: Rust ≥ 1.85, a C compiler, libclang (for bindgen), and on Linux the
usual Slint deps (fontconfig, xkbcommon, wayland/x11).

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

## Roadmap

1. ~~Workspace, FFI, port-agnostic backends, virtual ECU~~
2. ~~OBD2 end to end, UI shell, bus monitor~~
3. ~~Workspaces (Gauges / Normal / Advanced), settings, notifications, fault-memory watch~~
4. Fault codes in libOBD2: OBD2 modes $03/$04/$07, so the watch works on real ECUs
5. BMW DS2 datalink in libOBD2 + DS2 ECU simulator + DS2 pages (ident, fault memory, raw console)
6. Bridge firmware in libOBD2 (`include/bridge_proto.h`), first on `examples/stm32f4` over USB CDC
7. More PIDs in libOBD2

Built with Slint under its royalty-free desktop license (attribution on the About page).
