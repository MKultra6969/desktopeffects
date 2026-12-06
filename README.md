<div align="center">

<img src="assets/desktopeffects.svg" alt="desktopeffects logo" width="112" height="112" />

# desktopeffects [HARD WIP]

**GPU-accelerated, click-through desktop snow, rain, and atmospheric overlay for multi-monitor desktops.**

**ENG** · [RUS](README.ru.md)

[![Release](https://img.shields.io/github/v/release/MKultra6969/desktopeffects?include_prereleases&style=for-the-badge&logo=github&color=58a6ff&label=Release)](https://github.com/MKultra6969/desktopeffects/releases)
[![License: WTFPL](https://img.shields.io/badge/License-WTFPL-brightgreen.svg?style=for-the-badge)](LICENSE)

![Linux](https://img.shields.io/badge/Linux-X11%20%7C%20KDE%20Wayland%20%7C%20GNOME%20Wayland-FCC624?style=flat-square&logo=linux&logoColor=black)
![Windows](https://img.shields.io/badge/Windows-Win32%20%28UNSTABLE%29-0078D6?style=flat-square&logo=windows&logoColor=white)
![macOS](https://img.shields.io/badge/macOS-Metal%20%28UNSTABLE%29-555555?style=flat-square&logo=apple&logoColor=white)


<br />

[![Download Release](https://img.shields.io/badge/%E2%AC%87%EF%B8%8F_Download_Release-1f6feb?style=for-the-badge)](https://github.com/MKultra6969/desktopeffects/releases)
[![Report a Bug](https://img.shields.io/badge/%F0%9F%90%9B_Report_Bug-d73a4a?style=for-the-badge)](https://github.com/MKultra6969/desktopeffects/issues/new?template=01-bug_report.yml)
[![Request Feature](https://img.shields.io/badge/%E2%9C%A8_Request_Feature-2ea44f?style=for-the-badge)](https://github.com/MKultra6969/desktopeffects/issues/new?template=02-feature_request.yml)
[![Platform Issue](https://img.shields.io/badge/%F0%9F%96%A5%EF%B8%8F_Compositor_%2F_Platform-8957e5?style=for-the-badge)](https://github.com/MKultra6969/desktopeffects/issues/new?template=03-platform_compositor.yml)
[![Perf & GPU](https://img.shields.io/badge/%E2%9A%A1_Perf_%2F_GPU_Issue-db6d28?style=for-the-badge)](https://github.com/MKultra6969/desktopeffects/issues/new?template=04-performance_gpu.yml)

<br />

[Features](#features) • [Platform Support](#platform-support) • [Quality Presets](#quality-presets) • [Installation](#installation) • [CLI & Configuration](#cli--configuration) • [Roadmap](#roadmap) • [License](#license)

<br />

<img src="assets/desktopeffects-preview.webp" alt="desktopeffects overlay running on KDE Wayland" width="100%" />

<table>
  <tr>
    <td align="center" width="50%">
      <img src="assets/desktopeffects-snow.webp" alt="Snow, garland, and icicles" width="100%" /><br />
      <sub><b>Snow</b> — layered snowfall, warm garland &amp; icicles</sub>
    </td>
    <td align="center" width="50%">
      <img src="assets/desktopeffects-rain.webp" alt="Rain and Liquid Glass droplets" width="100%" /><br />
      <sub><b>Rain &amp; Liquid Glass</b> — rain streaks &amp; refractive glass droplets</sub>
    </td>
  </tr>
</table>

</div>

---

## Features

- **GPU-first simulation (`wgpu` + WGSL):** Compute and render pipelines driving falling snow particles across depth layers, window/screen ledge snowdrifts, sliding avalanche puffs on fast window movement, icicles, frost crystals, wind turbulence, cursor wake interaction, blizzard haze, and optional time-of-day tint.
- **Interactive snowballs:** Press Shift or right-click over a snowdrift to scoop one up (KDE Wayland uses the configurable `Meta+Shift+B` shortcut), then flick to throw it — the ball arcs with a powder trail and bursts on window ledges or the desktop floor.
- **Rain & Liquid Glass + Dual-Scene Mixing:** Rain streaks, ballistic splashes, cursor wiper, and liquid-glass window droplets — runnable standalone or mixed simultaneously with snow.
- **Click-through & multi-monitor ready:** Independent per-monitor render threads with mixed refresh-rate pacing (e.g., `144 Hz` + `60 Hz` simultaneously) and DPI/fractional-scale awareness.
- **Window occlusion & smart resource policies:**
  - Tracks stacked windows so snow accumulates on exposed top ledges (with rounded-corner support), gets occluded behind higher windows, and falls off when windows move or close.
  - **Adaptive Pace:** Dynamically scales frame pacing between calm, lively, and interactive states, with optional pause on screen lock.
  - **Fullscreen awareness:** Automatically pauses or caps FPS when a non-blacklisted fullscreen application is active (with configurable blacklist & whitelist).
  - **Battery saver:** Automatically switches to a lighter preset (default `Low`) on battery power and restores the previous preset on AC.
- **5 Built-in Quality Presets:** `Pentium`, `Low`, `Mid`, `High`, and `SUPERMEGAULTRA` (plus automatic `Custom` when tweaked).
- **Lightweight daemon + on-demand GUI (`iced`):** Background daemon with minimal memory footprint; `desktopeffects --settings` launches a single-instance native settings window over local IPC, alongside live hot-reload of `~/.config/desktopeffects/config.toml`.
- **Two UI languages:** English (`ENG`, the default) and Russian (`RUS`), switchable in the settings window; the system tray and GNOME panel menus follow the same setting.

---

## Platform Support

| Backend | Overlay Mechanism | Window & Cursor Tracking | Tray / Panel |
| :--- | :--- | :--- | :--- |
| **Linux X11** | `x11rb` ARGB32 + XFixes/Shape click-through | `_NET_CLIENT_LIST_STACKING`, RandR, `XIQueryPointer` | `StatusNotifierItem` (`ksni`) |
| **Linux KDE Wayland** | `wlr-layer-shell` | Temporary runtime KWin D-Bus script (unloaded on exit) | `StatusNotifierItem` (`ksni`) |
| **Linux GNOME Wayland** | `xdg-shell` + GNOME Shell 45–50 extension | Bundled `GnomeBridge` D-Bus extension (`desktopeffects@desktopeffects.org`) | Top-panel snowflake button (or AppIndicator) |
| **Windows 10 / 11 (`UNSTABLE`)** | Win32 click-through + Direct3D 12 / DirectComposition | `EnumDisplayMonitors`, `EnumWindows`, `GetCursorPos` | Native system tray + power status |
| **macOS 13+ (`UNSTABLE`)** | Click-through `NSPanel` + `CAMetalLayer` (Metal) | `NSScreen`, `CGWindowListCopyWindowInfo`, `NSEvent` | Menu Bar (`NSStatusItem` / `tray-icon`) + `IOKit` power status |

> [!WARNING]
> **Windows** and **macOS** builds are labeled **UNSTABLE**. Linux is the primary platform; prebuilt archives for Windows (`x86_64`) and macOS (Universal `arm64` + `x86_64`) are included in GitHub Releases for testing, but may still have rough edges or platform-specific issues.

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

### 1. Prebuilt Release Bundles

Download the latest archive for your platform from [**GitHub Releases**](https://github.com/MKultra6969/desktopeffects/releases):

#### Linux (`x86_64`: glibc & musl)

Each bundle ships both a **glibc (`>= 2.30`)** binary and a **dynamic musl** binary (for Alpine / Void musl / Chimera, since Vulkan/Wayland/X11/xkbcommon are loaded via `dlopen`), along with the GNOME Shell extension and `.desktop` entries:

```bash
tar -xzf desktopeffects-*-linux-x86_64.tar.gz
cd desktopeffects-*-linux-x86_64
./install.sh          # installs to ~/.local (no sudo); --system for /usr; --uninstall to remove
```

> [!IMPORTANT]
> **First-time setup on GNOME Wayland (GNOME 45–50):**
> GNOME Shell only scans new extensions at session startup. After running `./install.sh` (or system installation), log out and log back in once, then enable the extension:
> ```bash
> gnome-extensions enable desktopeffects@desktopeffects.org
> ```

#### Windows (`x86_64`) — `UNSTABLE`

Download `desktopeffects-*-windows-x86_64.zip`, extract it to any folder, and run `desktopeffects.exe` (or `desktopeffects.exe --settings` to open settings).

#### macOS (Universal `arm64` + `x86_64`, macOS 13+) — `UNSTABLE`

Download `desktopeffects-*-macos-universal.zip`, extract it, and move `DesktopEffects.app` to `/Applications`. Because the app bundle is currently ad-hoc signed, clear the macOS quarantine attribute once before launching:

```bash
xattr -cr /Applications/DesktopEffects.app
```

Then open **DesktopEffects** from `/Applications` (the icon appears in the Menu Bar; double-clicking `DesktopEffects.app` again opens Settings).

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
| `--backend=<BACKEND>` | Force backend: `auto`, `x11`, `kde-wayland` (`kde`), `gnome-wayland` (`gnome`), `windows` (`win32`), or `macos` (`darwin`, `cocoa`, `metal`). |
| `--preset=<PRESET>` | Override startup preset: `pentium`, `low`, `mid`, `high`, or `supermegaultra` (`ultra`). |
| `--debug` | Enable verbose `debug` logging and translucent diagnostic overlay border. |
| `--diagnose` | Print a platform diagnostic report and exit (`--diagnose-out=<PATH>` also saves it to a file). |
| `--version`, `-V` | Print the current version. |
| `--check-update` | Check the latest GitHub Release and print whether an update is available. |
| `--update` | Download, verify (`SHA-256`), and install the latest GitHub Release if available. |
| `-h`, `--help` | Print CLI usage. |

Configuration is stored at `~/.config/desktopeffects/config.toml` and supports live hot-reload as well as real-time updates from `--settings`.

### Updates

Updates are installed manually: download the new release bundle (or `git pull` and rebuild), then run the same `install.sh` again. Your configuration is preserved.

The running daemon also checks the latest GitHub Release every 6 hours and sends a desktop notification when a newer version exists. Use `desktopeffects --check-update` for a manual check.

---

## Development

Linux builds need ALSA development headers for sound output: `sudo apt install libasound2-dev` on Debian/Ubuntu, or `sudo dnf install alsa-lib-devel` on Fedora.

```bash
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

---

## Roadmap

- [x] Add English and Russian localization (`ENG` / `RUS`, English by default)
- [ ] Rework settings UI/UX
- [ ] Add a physics-based Christmas tree with the ability to decorate, drag, and throw it across all monitors
- [x] Add the ability to pick up snowballs from snowdrifts and throw them
- [x] Rework/improve the glass effect on windows in rain mode

---

## Built With

- [`wgpu`](https://wgpu.rs/) — Cross-platform GPU abstraction & WGSL shaders
- [`iced`](https://iced.rs/) — Native cross-platform Rust GUI library
- [`smithay-client-toolkit`](https://github.com/Smithay/client-toolkit) & [`wayland-rs`](https://github.com/Smithay/wayland-rs) — Wayland & `wlr-layer-shell` client bindings
- [`x11rb`](https://github.com/psychon/x11rb) — Pure-Rust X11 protocol bindings
- [`zbus`](https://dbus2.github.io/zbus/) & [`ksni`](https://github.com/iovxw/ksni) — D-Bus & StatusNotifierItem system tray

---

## Contributors

- [@rydsu](https://github.com/rydsu) — settings UI/UX: restrained minimal redesign, floating save bar, IPC/update flow, animations and `DESIGN.md`.
- [@kexol](https://github.com/kexol) — Windows overlay fixes, live settings, tray parity, monitor hotplug and DirectComposition support.
- [@kiwrwby](https://github.com/kiwrwby) — macOS desktop ice ghosting fix (rendering desktop ice below windows).
- [@MKultra6969](https://github.com/MKultra6969) — project architecture, GPU simulation, rendering, platform backends and release engineering.

---

## Acknowledgements

- [`Snowhush`](https://github.com/mbezruchko/Snowhush) — an independent desktop snow/atmosphere project discovered after `desktopeffects` had already been started. Its approaches to window snow ledges, rain droplets, and liquid glass were used as a reference for improving this project. `desktopeffects` is not a fork of `Snowhush` and was not built on top of it.
- [`WinterOverlay`](https://github.com/mihailkotovski/WinterOverlay) — an independent native Windows winter desktop overlay project studied after `desktopeffects` had already been started. Its approaches to interactive icicles, corner frost with cursor melting, festive garland lighting, click fireworks, sound effects, as well as snowfall and snow-interaction mechanics were used as a reference for improving this project. `desktopeffects` is not a fork of `WinterOverlay` and was not built on top of it.

---

## License

Licensed under the [**WTFPL — Do What The Fuck You Want To Public License (Version 2)**](LICENSE).
