Name:           desktopeffects
Version:        0.1.0
Release:        1%{?dist}
Summary:        GPU-accelerated click-through desktop snow and winter overlay

License:        MIT OR Apache-2.0
URL:            https://github.com/desktopeffects/desktopeffects

Requires:       vulkan-loader
Requires:       libxkbcommon
Suggests:       gnome-shell

%description
desktopeffects renders GPU-accelerated snowfall, wind, cursor interaction,
icicles, frost, and snow accumulation directly onto your desktop while staying
click-through and automatically reacting to window positions and fullscreen apps.

%build
cargo build --release --locked

%install
rm -rf %{buildroot}
DESTDIR=%{buildroot} PREFIX=%{_prefix} bash packaging/install-linux.sh

%files
%{_bindir}/desktopeffects
%{_datadir}/icons/hicolor/scalable/apps/desktopeffects.svg
%{_datadir}/applications/desktopeffects.desktop
%{_datadir}/applications/desktopeffects-settings.desktop
%config(noreplace) /etc/xdg/autostart/desktopeffects.desktop
%{_datadir}/gnome-shell/extensions/desktopeffects@desktopeffects.org/metadata.json
%{_datadir}/gnome-shell/extensions/desktopeffects@desktopeffects.org/extension.js
