#!/usr/bin/env bash
set -u

# ==============================================================================
# DesktopEffects — сбор диагностики на macOS (двойной клик в Finder)
# ==============================================================================

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
OUTPUT_ZIP="$HOME/Desktop/DesktopEffects-MacOS-Report.zip"

printf '\n'
printf '============================================================\n'
printf '  ❄️  DesktopEffects — сбор диагностического отчёта macOS\n'
printf '============================================================\n'
printf '\n'

# Поиск DesktopEffects.app в порядке приоритета
APP_PATH=""
for candidate in \
  "/Applications/DesktopEffects.app" \
  "$SCRIPT_DIR/DesktopEffects.app" \
  "$HOME/Applications/DesktopEffects.app"; do
  if [[ -x "$candidate/Contents/MacOS/desktopeffects" ]]; then
    APP_PATH="$candidate"
    break
  fi
done

STAGING_ROOT="$(mktemp -d 2>/dev/null || mktemp -d -t desktopeffects-report)"
REPORT_DIR="$STAGING_ROOT/DesktopEffects-MacOS-Report"
mkdir -p "$REPORT_DIR"

cleanup() {
  rm -rf "$STAGING_ROOT"
}
trap cleanup EXIT

# 1. Информация о системе (sw_vers + uname -a)
{
  printf '=== Date ===\n'
  date 2>&1 || true
  printf '\n=== sw_vers ===\n'
  if command -v sw_vers >/dev/null 2>&1; then
    sw_vers 2>&1 || true
  else
    printf 'sw_vers not found\n'
  fi
  printf '\n=== uname -a ===\n'
  uname -a 2>&1 || true
  printf '\n=== Located DesktopEffects.app ===\n'
  printf '%s\n' "${APP_PATH:-<not found>}"
} > "$REPORT_DIR/system-info.txt"

# 2. Встроенная диагностика desktopeffects --diagnose
if [[ -n "$APP_PATH" ]]; then
  BIN_PATH="$APP_PATH/Contents/MacOS/desktopeffects"
  printf '• Найдено приложение: %s\n' "$APP_PATH"
  printf '• Запускаю диагностику (--diagnose)...\n'
  "$BIN_PATH" --diagnose > "$REPORT_DIR/diagnose.txt" 2>&1
  DIAG_EXIT=$?
  if [[ "$DIAG_EXIT" -ne 0 ]]; then
    printf '\n[collect-logs.command] --diagnose exited with status %s\n' "$DIAG_EXIT" >> "$REPORT_DIR/diagnose.txt"
    printf '  ! Диагностика завершилась с кодом %s (вывод всё равно сохранён).\n' "$DIAG_EXIT"
  else
    printf '  ✓ Диагностика сохранена (diagnose.txt).\n'
  fi
else
  printf '  ! DesktopEffects.app не найден в /Applications, рядом со скриптом или в ~/Applications.\n'
  {
    printf 'DesktopEffects.app was not found in:\n'
    printf '  1. /Applications/DesktopEffects.app\n'
    printf '  2. %s/DesktopEffects.app\n' "$SCRIPT_DIR"
    printf '  3. %s/Applications/DesktopEffects.app\n' "$HOME"
  } > "$REPORT_DIR/diagnose.txt"
fi

# 3. Копируем логи и конфигурацию, если они существуют
LOG_DIR="$HOME/Library/Logs/DesktopEffects"
CONFIG_FILE="$HOME/Library/Application Support/org.desktopeffects.desktopeffects/config.toml"

copied_any_logs=0
for log_name in desktopeffects.log desktopeffects.log.1 crash.log; do
  if [[ -f "$LOG_DIR/$log_name" ]]; then
    cp "$LOG_DIR/$log_name" "$REPORT_DIR/$log_name" 2>/dev/null || true
    printf '  ✓ Добавлен файл: %s\n' "$log_name"
    copied_any_logs=1
  fi
done

if [[ "$copied_any_logs" -eq 0 ]]; then
  printf '  • Логи в ~/Library/Logs/DesktopEffects пока отсутствуют.\n'
fi

if [[ -f "$CONFIG_FILE" ]]; then
  cp "$CONFIG_FILE" "$REPORT_DIR/config.toml" 2>/dev/null || true
  printf '  ✓ Добавлен файл: config.toml\n'
else
  printf '  • Файл настроек config.toml пока отсутствует.\n'
fi

# 4. Упаковываем всё в архив на Рабочем столе
mkdir -p "$HOME/Desktop"
rm -f "$OUTPUT_ZIP"

ZIP_OK=0
if command -v ditto >/dev/null 2>&1; then
  if ditto -c -k --keepParent "$REPORT_DIR" "$OUTPUT_ZIP"; then
    ZIP_OK=1
  fi
fi

if [[ "$ZIP_OK" -eq 0 ]] && command -v zip >/dev/null 2>&1; then
  if (cd "$STAGING_ROOT" && zip -rq "$OUTPUT_ZIP" "DesktopEffects-MacOS-Report"); then
    ZIP_OK=1
  fi
fi

printf '\n'
if [[ "$ZIP_OK" -eq 1 && -f "$OUTPUT_ZIP" ]]; then
  printf '============================================================\n'
  printf '  ✅ Готово!\n'
  printf '  Файл DesktopEffects-MacOS-Report.zip появился на Рабочем столе:\n'
  printf '  %s\n' "$OUTPUT_ZIP"
  printf '\n'
  printf '  Просто отправь этот архив мне (вместе с коротким видео\n'
  printf '  экрана на 15–20 секунд, если получится).\n'
  printf '============================================================\n'
else
  printf '  ✗ Не удалось создать архив на Рабочем столе (%s).\n' "$OUTPUT_ZIP"
  printf '  Попробуй проверить свободное место и права доступа к Рабочему столу.\n'
fi

printf '\n'
read -r -p "Нажми Enter, чтобы закрыть это окно... " _
