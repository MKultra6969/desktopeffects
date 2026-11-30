#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PREFIX="${PREFIX:-/usr}"
DESTDIR="${DESTDIR:-}"
BIN_PATH="${BIN_PATH:-$ROOT_DIR/target/release/desktopeffects}"
EXT_UUID="desktopeffects@desktopeffects.org"

if [[ ! -x "$BIN_PATH" ]]; then
  echo "Release binary not found at $BIN_PATH; building first..."
  cargo build --release --manifest-path "$ROOT_DIR/Cargo.toml"
fi

install -Dm755 "$BIN_PATH" "$DESTDIR$PREFIX/bin/desktopeffects"
install -Dm644 "$ROOT_DIR/assets/desktopeffects.svg" "$DESTDIR$PREFIX/share/icons/hicolor/scalable/apps/desktopeffects.svg"
install -Dm644 "$ROOT_DIR/assets/desktopeffects.desktop" "$DESTDIR$PREFIX/share/applications/desktopeffects.desktop"
install -Dm644 "$ROOT_DIR/assets/desktopeffects-settings.desktop" "$DESTDIR$PREFIX/share/applications/desktopeffects-settings.desktop"
install -Dm644 "$ROOT_DIR/assets/desktopeffects-autostart.desktop" "$DESTDIR/etc/xdg/autostart/desktopeffects.desktop"

EXT_SRC="$ROOT_DIR/crates/de-platform/src/linux/gnome_extension"
EXT_DST="$DESTDIR$PREFIX/share/gnome-shell/extensions/$EXT_UUID"
install -Dm644 "$EXT_SRC/metadata.json" "$EXT_DST/metadata.json"
install -Dm644 "$EXT_SRC/extension.js" "$EXT_DST/extension.js"

echo "Installed desktopeffects to $DESTDIR$PREFIX/bin/desktopeffects"
echo "Installed GNOME Shell extension to $EXT_DST"
