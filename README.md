# desktopeffects

GPU-accelerated, click-through desktop snow and winter overlay for multi-monitor desktops.

## Highlights

- **GPU-first simulation (`wgpu` + WGSL):** Compute and render pipeline handling falling snow particles across depth layers, terrain/window-top snow drift accumulation, sliding avalanche puffs on fast window movement, icicles along screen and window edges, frost crystals, wind turbulence, cursor wake interaction, and optional time-of-day tint.
- **Click-through & multi-monitor ready:** Independent per-monitor render threads with mixed refresh-rate pacing (e.g., 144 Hz + 60 Hz simultaneously) and DPI-aware scaling.
- **Window occlusion & fullscreen awareness:** Tracks stacked windows so snow accumulates on top ledges, gets occluded behind higher windows, falls off when windows move or close, and pauses or reduces FPS automatically when a non-blacklisted fullscreen application is active.
- **5 Built-in Quality Presets:** `Pentium`, `Low`, `Mid`, `High`, and `SUPERMEGAULTRA` (plus automatic `Custom` when tweaked).
- **Power policy:** Automatically switches to a lighter preset (default `Low`) on battery power and restores the previous preset on AC.
- **On-demand GUI settings (`iced`):** Separate single-instance settings window (`desktopeffects --settings`) communicating live with the background daemon over local IPC, plus hot-reload of `~/.config/desktopeffects/config.toml`.

## Workspace Crates

- [`crates/de-core`](crates/de-core) — Config (`TOML`), presets, IPC protocol, policy engine (fullscreen & battery rules), occlusion & cursor math.
- [`crates/de-render`](crates/de-render) — `wgpu` context, per-monitor transparent overlay surfaces, thread-safe surface reconfiguration gate, and independent monitor render threads.
- [`crates/de-scene-snow`](crates/de-scene-snow) — WGSL compute/render shaders and CPU occlusion delta bridge for snow particles, drift grid, icicles, frost, and compositing.
- [`crates/de-platform`](crates/de-platform) — Platform backends:
  - **Linux X11:** `x11rb` + XFixes/Shape click-through input region, `_NET_CLIENT_LIST_STACKING`, `XIQueryPointer`.
  - **Linux KDE Wayland:** `wlr-layer-shell` overlay, temporary runtime KWin script (`KWinBridge`) over D-Bus for window geometry/stacking & cursor, cleanly unloaded on exit.
  - **Linux GNOME Wayland:** `xdg-shell` overlay paired with the bundled GNOME Shell extension (`desktopeffects@desktopeffects.org`) for overlay positioning, cursor, and window list; falls back cleanly to a panel toggle if the extension is not enabled.
  - **Linux Tray & Power:** `StatusNotifierItem` (`ksni`) tray menu and `UPower` battery monitoring.
  - **Windows:** Win32 layered/transparent/toolwindow overlay (`WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE`), `DwmExtendFrameIntoClientArea`, `EnumDisplayMonitors`, `EnumWindows` + `DWMWA_EXTENDED_FRAME_BOUNDS`, `GetCursorPos`, `GetSystemPowerStatus`, and `tray-icon`.
- [`crates/de-ui`](crates/de-ui) — Single-instance `iced` settings application with Overview, Snow, Atmosphere, and Performance/Monitors tabs.

## Building & Running

Requires Rust toolchain (`rustup` / `cargo` 2024 edition).

```bash
cargo build --release
```

Run the overlay daemon:

```bash
./target/release/desktopeffects
```

Open the live settings window (while daemon is running):

```bash
./target/release/desktopeffects --settings
```

### CLI Options

- `--settings` — Launch the native `iced` settings window (focuses an already open instance if running).
- `--backend=<auto|x11|kde-wayland|gnome-wayland|windows>` — Override automatic session backend detection.
- `--preset=<pentium|low|mid|high|supermegaultra>` — Override the active quality preset on startup.
- `--debug` — Enable verbose debug logging and diagnostic render markers.
- `-h`, `--help` — Print CLI usage.

## Linux Installation & Packaging

Quick system installation (binary, `.desktop` launchers, XDG autostart, and GNOME Shell extension into `/usr/share/gnome-shell/extensions/desktopeffects@desktopeffects.org/`):

```bash
sudo bash packaging/install-linux.sh
```

Packaging templates are included in `packaging/`:
- Arch AUR: [`packaging/PKGBUILD`](packaging/PKGBUILD)
- RPM spec: [`packaging/desktopeffects.spec`](packaging/desktopeffects.spec)
- Debian package metadata: [`packaging/debian/`](packaging/debian/control)
- Desktop launchers & autostart: [`assets/`](assets/desktopeffects.desktop)

After installing on GNOME Wayland, enable the extension and re-login (or restart GNOME Shell):

```bash
gnome-extensions enable desktopeffects@desktopeffects.org
```

## Verification

```bash
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## TODO

- [ ] Add English localization (`ENG` locale)
- [ ] Rework settings UI/UX
- [ ] Add a physics-based Christmas tree with the ability to decorate, drag, and throw it across all monitors
- [ ] Add the ability to pick up snowballs from snowdrifts and throw them
- [ ] Rework/improve the glass effect on windows in rain mode
