#!/usr/bin/env bash
set -euo pipefail

# ==============================================================================
# desktopeffects installer for Linux bundles
#
#   ./install.sh                 install/update in ~/.local (no sudo)
#   sudo ./install.sh --system   install/update in /usr
#   ./install.sh --uninstall     remove the user-local installation
#   sudo ./install.sh --uninstall --system
# ==============================================================================

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
EXT_UUID="desktopeffects@desktopeffects.org"
MODE="user"
UNINSTALL=0
LIBC_OVERRIDE="auto"

# ---------- pretty output -----------------------------------------------------

if [[ -t 1 && -z "${NO_COLOR:-}" ]]; then
  RESET=$'\033[0m'
  BOLD=$'\033[1m'
  DIM=$'\033[2m'
  RED=$'\033[31m'
  GREEN=$'\033[32m'
  YELLOW=$'\033[33m'
  BLUE=$'\033[34m'
  CYAN=$'\033[36m'
else
  RESET=""
  BOLD=""
  DIM=""
  RED=""
  GREEN=""
  YELLOW=""
  BLUE=""
  CYAN=""
fi

say()  { printf '%s\n' "$*"; }
info() { printf '%s  %s%s\n' "$DIM" "$*" "$RESET"; }
ok()   { printf '%s  ✓%s %s\n' "$GREEN" "$RESET" "$*"; }
warn() { printf '%s  !%s %s\n' "$YELLOW" "$RESET" "$*" >&2; }
die()  { printf '%s  ✗%s %s\n' "$RED" "$RESET" "$*" >&2; exit 1; }

banner() {
  say ""
  say "${CYAN}  ────────────────────────────────────────────────────────────${RESET}"
  say "${BOLD}   ❄  desktopeffects installer${RESET}"
  say "${DIM}      GPU winter overlay for your desktop${RESET}"
  say "${CYAN}  ────────────────────────────────────────────────────────────${RESET}"
  say ""
}

step() {
  say ""
  say "${BOLD}${CYAN}▸${RESET} ${BOLD}$*${RESET}"
}

print_help() {
  cat <<EOF
${BOLD}desktopeffects installer${RESET}

Usage:
  ./install.sh [--user | --system] [--uninstall] [--libc=auto|glibc|musl]

Options:
  --user                  Install into ~/.local (default, no sudo)
  --system                Install into /usr (requires root)
  --uninstall             Remove the installation
  --libc=auto|glibc|musl  Pick the bundled binary variant
  -h, --help              Show this help

The bundle ships two Linux binaries:
  desktopeffects           glibc >= 2.30 (most distributions)
  desktopeffects-musl      dynamic musl (Alpine, Void musl, Chimera)

GNOME Wayland: after the first extension install, sign out and back in once.
KDE Wayland: the KWin bridge script is loaded automatically by the daemon.
Windows: install.sh is Linux-only; use desktopeffects.exe on Windows.
EOF
}

# ---------- arguments ---------------------------------------------------------

for arg in "$@"; do
  case "$arg" in
    "--user") MODE="user" ;;
    "--system") MODE="system" ;;
    "--uninstall") UNINSTALL=1 ;;
    --libc=*)
      LIBC_OVERRIDE="${arg#--libc=}"
      case "$LIBC_OVERRIDE" in
        auto|glibc|musl) ;;
        *) die "Unknown --libc value: $LIBC_OVERRIDE (expected auto, glibc or musl)" ;;
      esac
      ;;
    "-h"|"--help") print_help; exit 0 ;;
    *) die "Unknown argument: $arg (try --help)" ;;
  esac
done

[[ "$(uname -s)" == "Linux" ]] || die "install.sh is for Linux. On Windows use desktopeffects.exe."

if [[ "$MODE" == "system" && "${EUID:-$(id -u)}" -ne 0 ]]; then
  die "System install needs root. Run: sudo ./install.sh --system"
fi

# ---------- paths -------------------------------------------------------------

if [[ "$MODE" == "system" ]]; then
  PREFIX="/usr"
  BIN_DST="$PREFIX/bin/desktopeffects"
  SHARE_DST="$PREFIX/share"
  EXT_DST="$SHARE_DST/gnome-shell/extensions/$EXT_UUID"
else
  BIN_DST="$HOME/.local/bin/desktopeffects"
  SHARE_DST="$HOME/.local/share"
  EXT_DST="$SHARE_DST/gnome-shell/extensions/$EXT_UUID"
fi

# ---------- uninstall ---------------------------------------------------------

if [[ "$UNINSTALL" -eq 1 ]]; then
  banner
  step "Removing desktopeffects"
  if command -v gnome-extensions >/dev/null 2>&1; then
    gnome-extensions disable "$EXT_UUID" >/dev/null 2>&1 || true
    ok "GNOME extension disabled"
  fi
  rm -f "$BIN_DST" \
        "$SHARE_DST/applications/desktopeffects.desktop" \
        "$SHARE_DST/applications/desktopeffects-settings.desktop" \
        "$SHARE_DST/icons/hicolor/scalable/apps/desktopeffects.svg"
  rm -f "${XDG_CONFIG_HOME:-$HOME/.config}/autostart/desktopeffects.desktop"
  if [[ "$MODE" == "system" ]]; then
    rm -f "/etc/xdg/autostart/desktopeffects.desktop"
  fi
  rm -rf "$EXT_DST"
  ok "Removed binary, desktop entries, icon and extension"
  info "Configuration kept at ~/.config/desktopeffects/config.toml"
  say ""
  say "${GREEN}${BOLD}  Done.${RESET}"
  say ""
  exit 0
fi

# ---------- preflight ---------------------------------------------------------

banner

step "Checking the bundle"
command -v install >/dev/null 2>&1 || die "The 'install' utility is missing."

for required in \
  "$ROOT_DIR/assets/desktopeffects.svg" \
  "$ROOT_DIR/assets/desktopeffects.desktop" \
  "$ROOT_DIR/assets/desktopeffects-settings.desktop" \
  "$ROOT_DIR/gnome-extension/metadata.json" \
  "$ROOT_DIR/gnome-extension/extension.js"; do
  [[ -f "$required" ]] || die "Missing bundle file: $required"
done
ok "Bundle files present"

detect_libc() {
  if [[ "$LIBC_OVERRIDE" != "auto" ]]; then
    printf '%s\n' "$LIBC_OVERRIDE"
    return
  fi
  if ls /lib/ld-musl-*.so.1 >/dev/null 2>&1 || ldd --version 2>&1 | grep -qi musl; then
    printf 'musl\n'
  else
    printf 'glibc\n'
  fi
}

check_glibc_version() {
  local ver major minor
  ver="$(ldd --version 2>&1 | head -n1 | grep -oE '[0-9]+\.[0-9]+$' || true)"
  [[ -n "$ver" ]] || return
  major="${ver%%.*}"
  minor="${ver#*.}"
  if (( major < 2 || (major == 2 && minor < 30) )); then
    warn "This glibc binary needs GLIBC >= 2.30; detected $ver."
    warn "Use --libc=musl only on a musl system, or rebuild locally."
  fi
}

TARGET_LIBC="$(detect_libc)"
SRC_BIN=""
if [[ "$TARGET_LIBC" == "musl" ]]; then
  [[ -x "$ROOT_DIR/desktopeffects-musl" ]] || die "Missing desktopeffects-musl in $ROOT_DIR"
  SRC_BIN="$ROOT_DIR/desktopeffects-musl"
else
  check_glibc_version
  if [[ -x "$ROOT_DIR/desktopeffects-glibc" ]]; then
    SRC_BIN="$ROOT_DIR/desktopeffects-glibc"
  elif [[ -x "$ROOT_DIR/desktopeffects" ]]; then
    SRC_BIN="$ROOT_DIR/desktopeffects"
  else
    die "Missing the glibc desktopeffects binary in $ROOT_DIR"
  fi
fi
ok "Selected $TARGET_LIBC binary: ${SRC_BIN##*/}"

INSTALL_VERSION="$("$SRC_BIN" --version 2>/dev/null | awk '{print $2; exit}' || true)"
[[ -n "$INSTALL_VERSION" ]] || INSTALL_VERSION="unknown"

if [[ -x "$BIN_DST" ]]; then
  ACTION="Update"
  info "Existing installation found; updating in place."
else
  ACTION="Install"
fi

step "Install plan"
say "  ${DIM}Action${RESET}       $ACTION"
say "  ${DIM}Version${RESET}      $INSTALL_VERSION"
say "  ${DIM}Mode${RESET}         $MODE"
say "  ${DIM}Binary${RESET}       ${BIN_DST/#$HOME/~}"
say "  ${DIM}LIBC${RESET}         $TARGET_LIBC"
say "  ${DIM}Extension${RESET}    ${EXT_DST/#$HOME/~}"

# ---------- install -----------------------------------------------------------

step "Installing files"
install -Dm755 "$SRC_BIN" "$BIN_DST"
ok "Binary → ${BIN_DST/#$HOME/~}"
install -Dm644 "$ROOT_DIR/assets/desktopeffects.svg" \
  "$SHARE_DST/icons/hicolor/scalable/apps/desktopeffects.svg"
ok "Icon"
install -Dm644 "$ROOT_DIR/assets/desktopeffects.desktop" \
  "$SHARE_DST/applications/desktopeffects.desktop"
install -Dm644 "$ROOT_DIR/assets/desktopeffects-settings.desktop" \
  "$SHARE_DST/applications/desktopeffects-settings.desktop"
ok "Desktop entries"

if [[ "$MODE" == "user" ]]; then
  sed -i "s|^Exec=desktopeffects$|Exec=$BIN_DST|" \
    "$SHARE_DST/applications/desktopeffects.desktop"
  sed -i "s|^Exec=desktopeffects --settings$|Exec=$BIN_DST --settings|" \
    "$SHARE_DST/applications/desktopeffects-settings.desktop"
fi

install -Dm644 "$ROOT_DIR/gnome-extension/metadata.json" "$EXT_DST/metadata.json"
install -Dm644 "$ROOT_DIR/gnome-extension/extension.js" "$EXT_DST/extension.js"
ok "GNOME Shell extension"

# ---------- extension state ---------------------------------------------------

EXT_STATE="not checked"
IS_GNOME=0
if [[ "${XDG_CURRENT_DESKTOP:-}${DESKTOP_SESSION:-}" == *GNOME* ]]; then
  IS_GNOME=1
fi

if command -v gnome-extensions >/dev/null 2>&1; then
  gnome-extensions enable "$EXT_UUID" >/dev/null 2>&1 || true
  if gnome-extensions info "$EXT_UUID" 2>/dev/null | grep -qE 'State: ACTIVE|Enabled: Yes'; then
    EXT_STATE="active"
  else
    EXT_STATE="installed; sign out and back in once"
  fi
else
  EXT_STATE="installed (gnome-extensions CLI not found)"
fi

# ---------- summary -----------------------------------------------------------

say ""
say "${CYAN}  ────────────────────────────────────────────────────────────${RESET}"
say "${GREEN}${BOLD}  ✓  ${ACTION} complete${RESET}"
say "${CYAN}  ────────────────────────────────────────────────────────────${RESET}"
say "  ${DIM}Version${RESET}      $INSTALL_VERSION"
say "  ${DIM}Mode${RESET}         $MODE"
say "  ${DIM}Binary${RESET}       ${BIN_DST/#$HOME/~}"
say "  ${DIM}GNOME ext.${RESET}   $EXT_STATE"
say "  ${DIM}Config${RESET}       ~/.config/desktopeffects/config.toml"
say "${CYAN}  ────────────────────────────────────────────────────────────${RESET}"
say ""

if [[ "$MODE" == "user" ]]; then
  case ":$PATH:" in
    *":$HOME/.local/bin:"*) ;;
    *) warn "Add ~/.local/bin to PATH to run 'desktopeffects' without the full path." ;;
  esac
fi
if [[ "$IS_GNOME" -eq 1 && "$EXT_STATE" != "active" ]]; then
  say "${BOLD}Next step (GNOME Wayland):${RESET}"
  say "  1. Sign out of GNOME and back in once."
  say "  2. Run: gnome-extensions enable $EXT_UUID"
  say "  3. Start: desktopeffects"
  say ""
else
  say "${BOLD}Next steps:${RESET}"
  say "  Start the overlay:  ${BOLD}desktopeffects${RESET}"
  say "  Open settings:      ${BOLD}desktopeffects --settings${RESET}"
  say "  Check for updates:  ${BOLD}desktopeffects --check-update${RESET}"
  say ""
fi
info "Restart a running daemon to load this build; settings are kept across updates."
