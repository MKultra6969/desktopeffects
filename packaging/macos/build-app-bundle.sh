#!/usr/bin/env bash
set -euo pipefail

# ==============================================================================
# Build DesktopEffects.app Universal Bundle (arm64 + x86_64) for macOS
#
# Usage:
#   ./packaging/macos/build-app-bundle.sh \
#     --arm64 target/aarch64-apple-darwin/release/desktopeffects \
#     --x86_64 target/x86_64-apple-darwin/release/desktopeffects \
#     --version 0.3.2 \
#     --out-dir dist-ci
# ==============================================================================

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

ARM64_BIN=""
X86_64_BIN=""
VERSION=""
OUT_DIR=""

# ---------- pretty output -----------------------------------------------------

if [[ -t 1 && -z "${NO_COLOR:-}" ]]; then
  RESET=$'\033[0m'
  BOLD=$'\033[1m'
  DIM=$'\033[2m'
  RED=$'\033[31m'
  GREEN=$'\033[32m'
  YELLOW=$'\033[33m'
  CYAN=$'\033[36m'
else
  RESET=""
  BOLD=""
  DIM=""
  RED=""
  GREEN=""
  YELLOW=""
  CYAN=""
fi

say()  { printf '%s\n' "$*"; }
info() { printf '%s  %s%s\n' "$DIM" "$*" "$RESET"; }
ok()   { printf '%s  ✓%s %s\n' "$GREEN" "$RESET" "$*"; }
warn() { printf '%s  !%s %s\n' "$YELLOW" "$RESET" "$*" >&2; }
die()  { printf '%s  ✗%s %s\n' "$RED" "$RESET" "$*" >&2; exit 1; }
step() { say ""; say "${BOLD}${CYAN}▸${RESET} ${BOLD}$*${RESET}"; }

print_help() {
  cat <<EOF
DesktopEffects macOS Universal .app Bundle Builder

Usage:
  build-app-bundle.sh --arm64 <bin> --x86_64 <bin> --version <ver> --out-dir <dir>

Options:
  --arm64 <path>     Path to aarch64-apple-darwin release binary
  --x86_64 <path>    Path to x86_64-apple-darwin release binary
  --version <ver>    Bundle version string (e.g. 0.3.2)
  --out-dir <dir>    Output directory for DesktopEffects.app and zip archives
  -h, --help         Show this help
EOF
}

resolve_file_path() {
  local p="$1"
  local dir base
  dir="$(cd "$(dirname "$p")" && pwd)"
  base="$(basename "$p")"
  printf '%s/%s\n' "$dir" "$base"
}

# ---------- arguments ---------------------------------------------------------

while [[ $# -gt 0 ]]; do
  case "$1" in
    --arm64)
      [[ $# -ge 2 ]] || die "Missing value for --arm64"
      ARM64_BIN="$2"
      shift 2
      ;;
    --arm64=*)
      ARM64_BIN="${1#--arm64=}"
      shift
      ;;
    --x86_64)
      [[ $# -ge 2 ]] || die "Missing value for --x86_64"
      X86_64_BIN="$2"
      shift 2
      ;;
    --x86_64=*)
      X86_64_BIN="${1#--x86_64=}"
      shift
      ;;
    --version)
      [[ $# -ge 2 ]] || die "Missing value for --version"
      VERSION="$2"
      shift 2
      ;;
    --version=*)
      VERSION="${1#--version=}"
      shift
      ;;
    --out-dir)
      [[ $# -ge 2 ]] || die "Missing value for --out-dir"
      OUT_DIR="$2"
      shift 2
      ;;
    --out-dir=*)
      OUT_DIR="${1#--out-dir=}"
      shift
      ;;
    -h|--help)
      print_help
      exit 0
      ;;
    *)
      die "Unknown argument: $1 (try --help)"
      ;;
  esac
done

[[ -n "$ARM64_BIN" ]]  || die "Required argument missing: --arm64 <bin>"
[[ -n "$X86_64_BIN" ]] || die "Required argument missing: --x86_64 <bin>"
[[ -n "$VERSION" ]]    || die "Required argument missing: --version <ver>"
[[ -n "$OUT_DIR" ]]    || die "Required argument missing: --out-dir <dir>"

# ---------- preflight ---------------------------------------------------------

step "Validating inputs and toolchain"

[[ -f "$ARM64_BIN" ]]  || die "arm64 binary not found: $ARM64_BIN"
[[ -f "$X86_64_BIN" ]] || die "x86_64 binary not found: $X86_64_BIN"

PLIST_TEMPLATE="$SCRIPT_DIR/Info.plist.in"
COLLECT_LOGS_SCRIPT="$SCRIPT_DIR/collect-logs.command"
TEST_README="$SCRIPT_DIR/README-MACOS-TEST.md"
SVG_ICON="$REPO_ROOT/assets/desktopeffects.svg"

[[ -f "$PLIST_TEMPLATE" ]]      || die "Missing template: $PLIST_TEMPLATE"
[[ -f "$COLLECT_LOGS_SCRIPT" ]] || die "Missing script: $COLLECT_LOGS_SCRIPT"
[[ -f "$TEST_README" ]]         || die "Missing tester guide: $TEST_README"

for tool in lipo sips iconutil codesign ditto shasum; do
  command -v "$tool" >/dev/null 2>&1 || die "Required macOS tool not found: $tool"
done

ARM64_BIN="$(resolve_file_path "$ARM64_BIN")"
X86_64_BIN="$(resolve_file_path "$X86_64_BIN")"
mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"

TMP_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT

ok "Inputs validated (version $VERSION)"
info "arm64:   $ARM64_BIN"
info "x86_64:  $X86_64_BIN"
info "out-dir: $OUT_DIR"

# ---------- bundle skeleton & universal binary --------------------------------

step "Assembling Universal Binary"

APP_DIR="$OUT_DIR/DesktopEffects.app"
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"

UNIVERSAL_BIN="$APP_DIR/Contents/MacOS/desktopeffects"
lipo -create "$ARM64_BIN" "$X86_64_BIN" -output "$UNIVERSAL_BIN"
chmod +x "$UNIVERSAL_BIN"

LIPO_INFO="$(lipo -info "$UNIVERSAL_BIN")"
info "$LIPO_INFO"
if [[ "$LIPO_INFO" != *"arm64"* || "$LIPO_INFO" != *"x86_64"* ]]; then
  die "Universal binary verification failed; expected both arm64 and x86_64 in: $LIPO_INFO"
fi
ok "Universal binary verified (arm64 + x86_64)"

# ---------- AppIcon.icns generation -------------------------------------------

step "Generating AppIcon.icns"

ICON_1024_PNG="$TMP_DIR/icon-1024.png"

generate_base_icon() {
  if [[ -x "$ARM64_BIN" ]] && "$ARM64_BIN" --export-icon="$ICON_1024_PNG" >/dev/null 2>&1 && [[ -s "$ICON_1024_PNG" ]]; then
    ok "Exported 1024x1024 PNG via arm64 binary (--export-icon)"
    return 0
  fi

  warn "arm64 --export-icon unavailable on this host; trying x86_64 binary"
  if [[ -x "$X86_64_BIN" ]] && "$X86_64_BIN" --export-icon="$ICON_1024_PNG" >/dev/null 2>&1 && [[ -s "$ICON_1024_PNG" ]]; then
    ok "Exported 1024x1024 PNG via x86_64 binary (--export-icon)"
    return 0
  fi

  warn "--export-icon fallback: trying qlmanage on assets/desktopeffects.svg"
  if command -v qlmanage >/dev/null 2>&1 && [[ -f "$SVG_ICON" ]]; then
    local ql_out="$TMP_DIR/qlmanage"
    mkdir -p "$ql_out"
    if qlmanage -t -s 1024 -o "$ql_out" "$SVG_ICON" >/dev/null 2>&1; then
      local generated
      generated="$(find "$ql_out" -maxdepth 1 -name '*.png' -print -quit)"
      if [[ -n "$generated" && -s "$generated" ]]; then
        mv "$generated" "$ICON_1024_PNG"
        ok "Rendered 1024x1024 PNG via qlmanage"
        return 0
      fi
    fi
  fi

  return 1
}

generate_base_icon || die "Failed to generate 1024x1024 icon PNG (tried --export-icon and qlmanage)"

ICONSET_DIR="$TMP_DIR/AppIcon.iconset"
mkdir -p "$ICONSET_DIR"

ICON_SIZES=(
  "icon_16x16.png:16"
  "icon_16x16@2x.png:32"
  "icon_32x32.png:32"
  "icon_32x32@2x.png:64"
  "icon_128x128.png:128"
  "icon_128x128@2x.png:256"
  "icon_256x256.png:256"
  "icon_256x256@2x.png:512"
  "icon_512x512.png:512"
  "icon_512x512@2x.png:1024"
)

for entry in "${ICON_SIZES[@]}"; do
  filename="${entry%%:*}"
  px="${entry##*:}"
  sips -z "$px" "$px" "$ICON_1024_PNG" --out "$ICONSET_DIR/$filename" >/dev/null
done

iconutil -c icns "$ICONSET_DIR" -o "$APP_DIR/Contents/Resources/AppIcon.icns"
[[ -s "$APP_DIR/Contents/Resources/AppIcon.icns" ]] || die "iconutil produced empty AppIcon.icns"
ok "Built AppIcon.icns (all 10 iconset resolutions)"

# ---------- Info.plist --------------------------------------------------------

step "Rendering Info.plist"

VERSION_ESCAPED="${VERSION//\\/\\\\}"
VERSION_ESCAPED="${VERSION_ESCAPED//&/\\&}"
VERSION_ESCAPED="${VERSION_ESCAPED//|/\\|}"

PLIST_DST="$APP_DIR/Contents/Info.plist"
sed "s|@VERSION@|${VERSION_ESCAPED}|g" "$PLIST_TEMPLATE" > "$PLIST_DST"

if command -v plutil >/dev/null 2>&1; then
  plutil -lint "$PLIST_DST" >/dev/null
fi
ok "Rendered and validated Info.plist (version $VERSION)"

# ---------- ad-hoc code signing -----------------------------------------------

step "Signing DesktopEffects.app (ad-hoc)"

codesign --force --deep --sign - "$APP_DIR"
codesign --verify --deep --strict --verbose=2 "$APP_DIR"
ok "Code signature verified"

# ---------- release archive & checksum ----------------------------------------

step "Packaging release archive"

RELEASE_ZIP_NAME="desktopeffects-${VERSION}-macos-universal.zip"
RELEASE_ZIP_PATH="$OUT_DIR/$RELEASE_ZIP_NAME"
RELEASE_SHA_PATH="$OUT_DIR/${RELEASE_ZIP_NAME}.sha256"

rm -f "$RELEASE_ZIP_PATH" "$RELEASE_SHA_PATH"
ditto -c -k --sequesterRsrc --keepParent "$APP_DIR" "$RELEASE_ZIP_PATH"

(
  cd "$OUT_DIR"
  shasum -a 256 "$RELEASE_ZIP_NAME" > "${RELEASE_ZIP_NAME}.sha256"
)

ok "Created $RELEASE_ZIP_NAME"
info "$(cat "$RELEASE_SHA_PATH")"

# ---------- tester kit archive ------------------------------------------------

step "Packaging macOS tester kit"

TESTKIT_ZIP_NAME="desktopeffects-${VERSION}-macos-testkit.zip"
TESTKIT_ZIP_PATH="$OUT_DIR/$TESTKIT_ZIP_NAME"
TESTKIT_STAGE="$TMP_DIR/DesktopEffects-MacOS-TestKit"

mkdir -p "$TESTKIT_STAGE"
ditto "$APP_DIR" "$TESTKIT_STAGE/DesktopEffects.app"
cp "$COLLECT_LOGS_SCRIPT" "$TESTKIT_STAGE/collect-logs.command"
chmod +x "$TESTKIT_STAGE/collect-logs.command"
cp "$TEST_README" "$TESTKIT_STAGE/README-MACOS-TEST.md"

rm -f "$TESTKIT_ZIP_PATH"
ditto -c -k --sequesterRsrc --keepParent "$TESTKIT_STAGE" "$TESTKIT_ZIP_PATH"
ok "Created $TESTKIT_ZIP_NAME"

# ---------- summary -----------------------------------------------------------

say ""
say "${GREEN}${BOLD}Done! macOS artifacts ready in ${OUT_DIR}:${RESET}"
info "Bundle:      $APP_DIR"
info "Release zip: $RELEASE_ZIP_PATH"
info "SHA-256:     $RELEASE_SHA_PATH"
info "Test kit:    $TESTKIT_ZIP_PATH"
