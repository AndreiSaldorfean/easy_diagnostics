<h1 align="center"><img src="docs/brand/banner.png" width="100%" alt="Easy Diagnostics"></h1>
<p align="center">
  Desktop OBD2 diagnostics with a built-in ECU simulator<br>
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="https://github.com/AndreiSaldorfean/easy_diagnostics/releases/latest">Latest release</a> ·
  <a href="docs/development.md">Developer guide</a>
</p>

![Release](https://img.shields.io/github/v/release/AndreiSaldorfean/easy_diagnostics)
![Stars](https://img.shields.io/github/stars/AndreiSaldorfean/easy_diagnostics)
![Issues](https://img.shields.io/github/issues/AndreiSaldorfean/easy_diagnostics)
![License](https://img.shields.io/github/license/AndreiSaldorfean/easy_diagnostics)
![Last commit](https://img.shields.io/github/last-commit/AndreiSaldorfean/easy_diagnostics)

> **v0.1.0 · Experimental** — Tested on Linux with the virtual ISO 9141-2 K-line. Physical adapters and vehicles remain unverified for this release.

## 📌 Description

**Easy Diagnostics** lets you explore what an engine controller reports, watch live readings and investigate fault codes. Start with the simulated ECU or connect a compatible USB serial K-line cable. The app uses [libOBD2](https://github.com/AndreiSaldorfean/libOBD2) for the diagnostic protocol and [Slint](https://slint.dev) for the Rust desktop interface.

![Gauges showing simulated coolant temperature, history, fault memory and vehicle identification](docs/gauges.png)

## 🚀 Features

| Workspace | What you can do |
| --- | --- |
| **Gauges** | Watch coolant temperature and its history alongside fault memory and vehicle details. |
| **Normal** | Choose a saved car, browse engine systems and symptoms, inspect live readings and manage fault codes. |
| **Advanced** | Browse the services guide, send requests, inspect bus traffic and control the simulator. |

In **Normal → My garage**, add your vehicle and select its profile while disconnected. Choose **2000 BMW E46 320Ci** for the M52TUB20 with Siemens MS42 or **Generic OBD2** for another engine. Profile selection is manual. Both profiles use the existing libOBD2 connection and standard OBD2 readings. The BMW profile adds E46 illustrations and reference examples. It does not enable proprietary MS42 diagnostics.

After connecting in Normal mode, open **Engine → Fuel mixture** to compare banks or **What's wrong? → Rough idle** to see related readings and fault codes. Only measurements reported as supported and readable are polled. A missing reading does not indicate a fault. For an ECU that does not report support, use individual reads in Advanced.

![BMW engine overview with available measurements and symptom views on the simulated ECU](docs/engine-overview.png)

The **Advanced → Services guide** shows which parameters libOBD2 can read and which ones the connected ECU reports supporting. Expand a card to see units, example readings and sensor locations. Use **Read** for a single value or **Graph** for supported numeric readings.

![Services guide showing supported PIDs returned by the simulated ECU](docs/guide.png)

## 📦 Building

Use current stable Rust (1.92 or newer), a C11 compiler, libclang and a Linux desktop with X11 or Wayland. On Ubuntu, install the native build dependencies with

```bash
sudo apt install build-essential pkg-config libclang-dev libfontconfig1-dev libxkbcommon-dev libwayland-dev libx11-dev
```

Clone the project and fetch the pinned libOBD2 revision over HTTPS.

```bash
git clone https://github.com/AndreiSaldorfean/easy_diagnostics.git
cd easy_diagnostics
git submodule update --init vendor/libOBD2
cargo run --release --locked -p easy-diagnostics
```

For an archive with libOBD2 included, download **easy-diagnostics-0.1.0.tar.gz** from [v0.1.0](https://github.com/AndreiSaldorfean/easy_diagnostics/releases/tag/v0.1.0). Extract it and run the Cargo command inside the extracted folder. GitHub’s automatic source archives omit submodules.

## ⚡ Try it without hardware

1. Select **Virtual K-line** and press **Connect**. Allow a few seconds for the handshake.
2. Switch to **Gauges** to watch the simulated engine warm up.
3. In **Advanced → ECU simulator**, add a fault code such as `P0420`.
4. Wait for the next fault check (15 seconds by default), then open **Normal → Engine → Emissions**. The stored code also appears under **Check engine light** and **Fault codes**.

For USB serial setup, architecture and tests, see the [developer guide](docs/development.md).

## 📄 License

Project code is available under the [MIT license](LICENSE). The app uses Slint under its royalty-free desktop license, with attribution on the About page.
