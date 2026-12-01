<div align="center">

<img src="assets/desktopeffects.svg" alt="desktopeffects logo" width="112" height="112" />

# desktopeffects

**GPU-accelerated, click-through desktop snow, rain, and atmospheric overlay for multi-monitor desktops.**

[![CI](https://img.shields.io/github/actions/workflow/status/MKultra6969/desktopeffects/ci.yml?branch=main&style=for-the-badge&logo=githubactions&logoColor=white&label=CI)](https://github.com/MKultra6969/desktopeffects/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/MKultra6969/desktopeffects?include_prereleases&style=for-the-badge&logo=github&color=58a6ff&label=Release)](https://github.com/MKultra6969/desktopeffects/releases)
[![License: WTFPL](https://img.shields.io/badge/License-WTFPL-brightgreen.svg?style=for-the-badge)](LICENSE)
[![Rust 2024](https://img.shields.io/badge/Rust-2024%20Edition-orange.svg?style=for-the-badge&logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![wgpu + WGSL](https://img.shields.io/badge/GPU-wgpu%20%2B%20WGSL-blueviolet.svg?style=for-the-badge&logo=vulkan&logoColor=white)](https://wgpu.rs/)
[![iced](https://img.shields.io/badge/UI-iced-00add8.svg?style=for-the-badge)](https://iced.rs/)

![Linux](https://img.shields.io/badge/Linux-X11%20%7C%20KDE%20Wayland%20%7C%20GNOME%20Wayland-FCC624?style=flat-square&logo=linux&logoColor=black)
![Windows](https://img.shields.io/badge/Windows-Win32%20Overlay-0078D6?style=flat-square&logo=windows&logoColor=white)
[![GitHub Stars](https://img.shields.io/github/stars/MKultra6969/desktopeffects?style=flat-square&logo=github)](https://github.com/MKultra6969/desktopeffects/stargazers)
[![Open Issues](https://img.shields.io/github/issues/MKultra6969/desktopeffects?style=flat-square&logo=github)](https://github.com/MKultra6969/desktopeffects/issues)
[![PRs Welcome](https://img.shields.io/badge/PRs-welcome-brightgreen.svg?style=flat-square)](https://github.com/MKultra6969/desktopeffects/pulls)

<br />

[![Download Release](https://img.shields.io/badge/%E2%AC%87%EF%B8%8F_Download_Release-1f6feb?style=for-the-badge)](https://github.com/MKultra6969/desktopeffects/releases)
[![Report a Bug](https://img.shields.io/badge/%F0%9F%90%9B_Report_Bug-d73a4a?style=for-the-badge)](https://github.com/MKultra6969/desktopeffects/issues/new?template=01-bug_report.yml)
[![Request Feature](https://img.shields.io/badge/%E2%9C%A8_Request_Feature-2ea44f?style=for-the-badge)](https://github.com/MKultra6969/desktopeffects/issues/new?template=02-feature_request.yml)
[![Platform Issue](https://img.shields.io/badge/%F0%9F%96%A5%EF%B8%8F_Compositor_%2F_Platform-8957e5?style=for-the-badge)](https://github.com/MKultra6969/desktopeffects/issues/new?template=03-platform_compositor.yml)
[![Perf & GPU](https://img.shields.io/badge/%E2%9A%A1_Perf_%2F_GPU_Issue-db6d28?style=for-the-badge)](https://github.com/MKultra6969/desktopeffects/issues/new?template=04-performance_gpu.yml)

<br />

[Features](#features) • [Platform Support](#platform-support) • [Quality Presets](#quality-presets) • [Installation](#installation) • [CLI & Configuration](#cli--configuration) • [Roadmap](#roadmap) • [License](#license)

</div>

---

## Features

- **GPU-first simulation (`wgpu` + WGSL):** Compute and render pipelines driving falling snow particles across depth layers, window/screen ledge snowdrifts, sliding avalanche puffs on fast window movement, icicles, frost crystals, wind turbulence, cursor wake interaction, blizzard haze, and optional time-of-day tint.
- **Rain & Liquid Glass + Dual-Scene Mixing:** Rain streaks, ballistic splashes, cursor wiper, and liquid-glass window droplets — runnable standalone or mixed simultaneously with snow.
- **Click-through & multi-monitor ready:** Independent per-monitor render threads with mixed refresh-rate pacing (e.g., `144 Hz` + `60 Hz` simultaneously) and DPI/fractional-scale awareness.
- **Window occlusion & smart resource policies:**
  - Tracks stacked windows so snow accumulates on exposed top ledges (with rounded-corner support), gets occluded behind higher windows, and falls off when windows move or close.
  - **Adaptive Pace:** Dynamically scales frame pacing between calm, lively, and interactive states, with optional pause on screen lock.
  - **Fullscreen awareness:** Automatically pauses or caps FPS when a non-blacklisted fullscreen application is active (with configurable blacklist & whitelist).
  - **Battery saver:** Automatically switches to a lighter preset (default `Low`) on battery power and restores the previous preset on AC.
- **5 Built-in Quality Presets:** `Pentium`, `Low`, `Mid`, `High`, and `SUPERMEGAULTRA` (plus automatic `Custom` when tweaked).
- **Lightweight daemon + on-demand GUI (`iced`):** Background daemon with minimal memory footprint; `desktopeffects --settings` launches a single-instance native settings window over local IPC, alongside live hot-reload of `~/.config/desktopeffects/config.toml`.

---

## Platform Support

| Backend | Overlay Mechanism | Window & Cursor Tracking | Tray / Panel |
| :--- | :--- | :--- | :--- |
| **Linux X11** | `x11rb` ARGB32 + XFixes/Shape click-through | `_NET_CLIENT_LIST_STACKING`, RandR, `XIQueryPointer` | `StatusNotifierItem` (`ksni`) |
| **Linux KDE Wayland** | `wlr-layer-shell` | Temporary runtime KWin D-Bus script (unloaded on exit) | `StatusNotifierItem` (`ksni`) |
| **Linux GNOME Wayland** | `xdg-shell` + GNOME Shell 45–50 extension | Bundled `GnomeBridge` D-Bus extension (`desktopeffects@desktopeffects.org`) | Top-panel snowflake button (or AppIndicator) |
| **Windows 10 / 11** | Win32 layered topmost toolwindow + DWM | `EnumDisplayMonitors`, `EnumWindows`, `GetCursorPos` | Native system tray + power status |

---

## Quality Presets

| Preset | Max FPS | Particles / Monitor | Grid Cell | Depth Layers | Wind Octaves | Gusts | Icicles | Frost | Fog / Blizzard | Time Tint | Drift Smoothing |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :--- |
| `Pentium` | `30` | `1,500` | `8 px` | `1` | `0` | — | — | — | `0` | — | `Nearest` |
| `Low` | `60` | `5,000` | `4 px` | `2` | `1` | — | — | `Lv 1` | `0` | — | `Bilinear` |
| `Mid` | `60` | `15,000` | `3 px` | `3` | `2` | Yes | `Lv 1` | `Lv 2` | `1` | — | `SmoothSdf` |
| `High` | `144` | `45,000` | `2 px` | `4` | `3` | Yes | `Lv 2` | `Lv 2` | `2` | Yes | `SmoothSpecular` |
| `SUPERMEGAULTRA` | Native | `150,000` | `1 px` | `5` | `4` | Yes | `Lv 3` | `Lv 3` | `3` | Yes | `SubpixelRim` |

---

## Installation

### 1. Prebuilt Release Bundle (Linux x86_64: glibc & musl)

Download the latest archive from [**GitHub Releases**](https://github.com/MKultra6969/desktopeffects/releases). Each bundle ships both a **glibc (`>= 2.30`)** binary and a **dynamic musl** binary (for Alpine / Void musl / Chimera, since Vulkan/Wayland/X11/xkbcommon are loaded via `dlopen`), along with the GNOME Shell extension and `.desktop` entries:

```bash
tar -xzf desktopeffects-*-linux-x86_64-gnome-test.tar.gz
cd desktopeffects-*-linux-x86_64-gnome-test
./install.sh          # installs to ~/.local (no sudo); --system for /usr; --uninstall to remove
```

> [!IMPORTANT]
> **First-time setup on GNOME Wayland (GNOME 45–50):**
> GNOME Shell only scans new extensions at session startup. After running `./install.sh` (or system installation), log out and log back in once, then enable the extension:
> ```bash
> gnome-extensions enable desktopeffects@desktopeffects.org
> ```

### 2. Building from Source

Requires the Rust toolchain (`rustup` / `cargo`, Rust 2024 edition), a working Vulkan driver (`libvulkan1` / `vulkan-icd-loader` + Mesa or NVIDIA), and `libxkbcommon`:

```bash
git clone https://github.com/MKultra6969/desktopeffects.git
cd desktopeffects
cargo build --release
```

System-wide Linux installation (binary, icon, `.desktop` launchers, XDG autostart, and GNOME Shell extension):

```bash
sudo bash packaging/install-linux.sh
```

Packaging templates for Arch (`PKGBUILD`), RPM (`.spec`), and Debian are included under `packaging/`.

---

## CLI & Configuration

Start the background overlay daemon:

```bash
desktopeffects
```

Open the live settings window (while the daemon is running):

```bash
desktopeffects --settings
```

### CLI Options

| Flag | Description |
| :--- | :--- |
| `--settings` | Launch the native `iced` settings window (focuses an already open instance over IPC). |
| `--backend=<BACKEND>` | Force backend: `auto`, `x11`, `kde-wayland` (`kde`), `gnome-wayland` (`gnome`), or `windows` (`win32`). |
| `--preset=<PRESET>` | Override startup preset: `pentium`, `low`, `mid`, `high`, or `supermegaultra` (`ultra`). |
| `--debug` | Enable verbose `debug` logging and translucent diagnostic overlay border. |
| `-h`, `--help` | Print CLI usage. |

Configuration is stored at `~/.config/desktopeffects/config.toml` and supports live hot-reload as well as real-time updates from `--settings`.

---

## Development

```bash
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

---

## Roadmap

- [ ] Add English localization (`ENG` locale)
- [ ] Rework settings UI/UX
- [ ] Add a physics-based Christmas tree with the ability to decorate, drag, and throw it across all monitors
- [ ] Add the ability to pick up snowballs from snowdrifts and throw them
- [ ] Rework/improve the glass effect on windows in rain mode

---

## Built With

- [`wgpu`](https://wgpu.rs/) — Cross-platform GPU abstraction & WGSL shaders
- [`iced`](https://iced.rs/) — Native cross-platform Rust GUI library
- [`smithay-client-toolkit`](https://github.com/Smithay/client-toolkit) & [`wayland-rs`](https://github.com/Smithay/wayland-rs) — Wayland & `wlr-layer-shell` client bindings
- [`x11rb`](https://github.com/psychon/x11rb) — Pure-Rust X11 protocol bindings
- [`zbus`](https://dbus2.github.io/zbus/) & [`ksni`](https://github.com/iovxw/ksni) — D-Bus & StatusNotifierItem system tray

---

## License

Licensed under the [**WTFPL — Do What The Fuck You Want To Public License (Version 2)**](LICENSE).
