#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PREFIX="${PREFIX:-/usr}"
DESTDIR="${DESTDIR:-}"
BIN_PATH="${BIN_PATH:-$ROOT_DIR/target/release/desktopeffects}"
EXT_UUID="desktopeffects@desktopeffects.org"

if [[ -t 1 && -z "${NO_COLOR:-}" ]]; then
  RESET=$'\033[0m'; BOLD=$'\033[1m'; DIM=$'\033[2m'
  GREEN=$'\033[32m'; YELLOW=$'\033[33m'; CYAN=$'\033[36m'; RED=$'\033[31m'
else
  RESET=""; BOLD=""; DIM=""; GREEN=""; YELLOW=""; CYAN=""; RED=""
fi
ok()   { printf '%s  ✓%s %s\n' "$GREEN" "$RESET" "$*"; }
warn() { printf '%s  !%s %s\n' "$YELLOW" "$RESET" "$*" >&2; }
die()  { printf '%s  ✗%s %s\n' "$RED" "$RESET" "$*" >&2; exit 1; }
step() { printf '\n%s▸%s %s\n' "${BOLD}${CYAN}" "$RESET" "${BOLD}$*${RESET}"; }

printf '\n%s  ────────────────────────────────────────────────────────────%s\n' "$CYAN" "$RESET"
printf '%s   ❄  desktopeffects system installer%s\n' "$BOLD" "$RESET"
printf '%s      prefix: %s%s%s\n' "$DIM" "$DESTDIR" "$PREFIX" "$RESET"
printf '%s  ────────────────────────────────────────────────────────────%s\n' "$CYAN" "$RESET"

if [[ -z "$DESTDIR" && "${EUID:-$(id -u)}" -ne 0 ]]; then
  die "System install needs root. Run: sudo bash packaging/install-linux.sh"
fi

if [[ ! -x "$BIN_PATH" ]]; then
  warn "Release binary not found at $BIN_PATH; building first..."
  command -v cargo >/dev/null 2>&1 || die "cargo is missing; install Rust or run cargo build --release first."
  cargo build --release --manifest-path "$ROOT_DIR/Cargo.toml"
fi
[[ -x "$BIN_PATH" ]] || die "Release binary is not executable: $BIN_PATH"

for required in \
  "$ROOT_DIR/assets/desktopeffects.svg" \
  "$ROOT_DIR/assets/desktopeffects.desktop" \
  "$ROOT_DIR/assets/desktopeffects-settings.desktop" \
  "$ROOT_DIR/assets/desktopeffects-autostart.desktop" \
  "$ROOT_DIR/crates/de-platform/src/linux/gnome_extension/metadata.json" \
  "$ROOT_DIR/crates/de-platform/src/linux/gnome_extension/extension.js"; do
  [[ -f "$required" ]] || die "Missing required file: $required"
done

VERSION="$("$BIN_PATH" --version 2>/dev/null | awk '{print $2; exit}' || true)"
[[ -n "$VERSION" ]] || VERSION="unknown"

step "Installing desktopeffects $VERSION"
install -Dm755 "$BIN_PATH" "$DESTDIR$PREFIX/bin/desktopeffects"
ok "Binary → $DESTDIR$PREFIX/bin/desktopeffects"

install -Dm644 "$ROOT_DIR/assets/desktopeffects.svg" \
  "$DESTDIR$PREFIX/share/icons/hicolor/scalable/apps/desktopeffects.svg"
ok "Icon"

install -Dm644 "$ROOT_DIR/assets/desktopeffects.desktop" \
  "$DESTDIR$PREFIX/share/applications/desktopeffects.desktop"
install -Dm644 "$ROOT_DIR/assets/desktopeffects-settings.desktop" \
  "$DESTDIR$PREFIX/share/applications/desktopeffects-settings.desktop"
ok "Desktop entries"

install -Dm644 "$ROOT_DIR/assets/desktopeffects-autostart.desktop" \
  "$DESTDIR/etc/xdg/autostart/desktopeffects.desktop"
ok "Autostart"

EXT_SRC="$ROOT_DIR/crates/de-platform/src/linux/gnome_extension"
EXT_DST="$DESTDIR$PREFIX/share/gnome-shell/extensions/$EXT_UUID"
install -Dm644 "$EXT_SRC/metadata.json" "$EXT_DST/metadata.json"
install -Dm644 "$EXT_SRC/extension.js" "$EXT_DST/extension.js"
ok "GNOME Shell extension"

printf '\n%s  ────────────────────────────────────────────────────────────%s\n' "$CYAN" "$RESET"
printf '%s  ✓  Installed%s\n' "${GREEN}${BOLD}" "$RESET"
printf '%s  ────────────────────────────────────────────────────────────%s\n' "$CYAN" "$RESET"
printf '  %sVersion%s   %s\n' "$DIM" "$RESET" "$VERSION"
printf '  %sBinary%s    %s/bin/desktopeffects\n' "$DIM" "$RESET" "$DESTDIR$PREFIX"
printf '  %sConfig%s    ~/.config/desktopeffects/config.toml\n' "$DIM" "$RESET"
printf '%s  ────────────────────────────────────────────────────────────%s\n\n' "$CYAN" "$RESET"
printf '  Start:        %sdesktopeffects%s\n' "$BOLD" "$RESET"
printf '  Settings:     %sdesktopeffects --settings%s\n' "$BOLD" "$RESET"
printf '  Updates:      %sdesktopeffects --check-update%s\n\n' "$BOLD" "$RESET"

if command -v systemctl >/dev/null 2>&1; then
  warn "Log out and back in (or restart a running daemon) to load this build."
fi
