#!/usr/bin/env bash
set -euo pipefail

# ==============================================================================
# Установщик desktopeffects для Linux (GNOME Wayland / X11 / KDE)
#
# ОСОБЕННОСТИ УСТАНОВКИ (важно прочитать перед использованием):
#
# 1. glibc vs musl (в архиве есть ОБА варианта):
#    - desktopeffects (glibc): собран в Debian 11 (требует GLIBC >= 2.30),
#      подходит для большинства дистрибутивов (Ubuntu 20.04+, Debian 11+,
#      Fedora, Arch, Linux Mint, Pop!_OS и др.).
#    - desktopeffects-musl (musl): собран в Alpine Linux с динамической
#      линковкой (-C target-feature=-crt-static под /lib/ld-musl-x86_64.so.1)
#      для musl-дистрибутивов (Alpine Linux, Void Linux musl, Chimera Linux).
#    - Почему musl-сборка динамическая, а не полностью статическая:
#      приложение загружает Vulkan (libvulkan.so.1), Wayland (libwayland-client.so.0),
#      X11 (libxcb.so.1) и libxkbcommon.so.0 через dlopen, который в статическом
#      musl (+crt-static) не поддерживается. Поэтому на musl-системах должны
#      быть установлены musl-пакеты vulkan-loader / mesa-vulkan / wayland / libxkbcommon.
#    - Установщик сам определяет libc системы (или принимает --libc=glibc|musl)
#      и ставит нужный бинарник под именем desktopeffects.
#
# 2. Особенность GNOME Wayland (расширение GNOME Shell 45–50):
#    - GNOME Mutter не поддерживает wlr-layer-shell, поэтому позиционирование
#      оверлея поверх окон, click-through, скрытие из Alt+Tab/Overview и трекинг
#      окон/курсора работают через встроенное расширение:
#        desktopeffects@desktopeffects.org
#    - GNOME Shell сканирует новые расширения ТОЛЬКО при старте сессии.
#      Поэтому после ПЕРВОЙ установки нужно:
#        а) выполнить ./install.sh (или запустить бинарник — он сам скопирует
#           расширение в ~/.local/share/gnome-shell/extensions/);
#        б) ОДИН РАЗ выйти из сессии GNOME и войти снова (re-login);
#        в) включить расширение:
#             gnome-extensions enable desktopeffects@desktopeffects.org
#    - На GNOME без расширения AppIndicator иконка в трее отсутствует —
#      вместо неё расширение автоматически добавляет кнопку снежинки в верхнюю
#      панель GNOME (пауза, пресет, настройки, выход).
#
# 3. Runtime-зависимости системы:
#    - Vulkan loader + рабочий драйвер GPU (libvulkan1 / vulkan-icd-loader, Mesa или NVIDIA)
#    - libxkbcommon (и wayland-libs / libxcb в зависимости от сессии)
#
# 4. Режимы установки:
#    - По умолчанию (--user): ставит всё в ~/.local без прав root/sudo.
#    - Системный (--system): ставит в /usr (требует sudo).
#    - Удаление (--uninstall): удаляет пользовательскую установку и отключает расширение.
# ==============================================================================

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
EXT_UUID="desktopeffects@desktopeffects.org"
MODE="user"
LIBC_OVERRIDE="auto"

print_help() {
  cat <<'EOF'
Usage: ./install.sh [--user | --system | --uninstall] [--libc=auto|glibc|musl]

Опции:
  --user                  Установка в ~/.local (по умолчанию, без sudo)
  --system                Установка в /usr (требует root/sudo)
  --uninstall             Удалить файлы из ~/.local и отключить расширение GNOME
  --libc=auto|glibc|musl  Выбрать вариант бинарника вручную (по умолчанию auto)
  -h, --help              Показать эту справку и особенности установки

Особенности установки:
  1) glibc vs musl (оба бинарника в комплекте):
     - glibc (desktopeffects): требует GLIBC >= 2.30 (Ubuntu 20.04+, Debian 11+,
       Fedora, Arch и др.).
     - musl (desktopeffects-musl): динамическая musl-сборка под
       /lib/ld-musl-x86_64.so.1 (Alpine Linux, Void musl, Chimera), т.к.
       Vulkan/Wayland/xkbcommon загружаются через dlopen.
  2) GNOME Wayland (GNOME 45–50):
     - Устанавливается расширение desktopeffects@desktopeffects.org.
     - После ПЕРВОЙ установки нужно 1 раз перелогиниться (выход/вход в GNOME),
       затем выполнить: gnome-extensions enable desktopeffects@desktopeffects.org
  3) Требуется рабочий Vulkan-драйвер (libvulkan1 / vulkan-icd-loader + Mesa/NVIDIA).
EOF
}

for arg in "$@"; do
  case "$arg" in
    "--user")
      MODE="user"
      ;;
    "--system")
      MODE="system"
      ;;
    "--uninstall")
      MODE="uninstall"
      ;;
    --libc=*)
      LIBC_OVERRIDE="${arg#--libc=}"
      case "$LIBC_OVERRIDE" in
        auto|glibc|musl) ;;
        *)
          echo "Ошибка: неизвестное значение --libc=$LIBC_OVERRIDE (допустимо: auto|glibc|musl)" >&2
          exit 1
          ;;
      esac
      ;;
    "-h"|"--help")
      print_help
      exit 0
      ;;
    *)
      echo "Неизвестный параметр: $arg (используйте --help)" >&2
      exit 1
      ;;
  esac
done

if [[ "$MODE" == "uninstall" ]]; then
  if command -v gnome-extensions >/dev/null 2>&1; then
    gnome-extensions disable "$EXT_UUID" >/dev/null 2>&1 || true
  fi
  rm -f "$HOME/.local/bin/desktopeffects" \
        "$HOME/.local/share/applications/desktopeffects.desktop" \
        "$HOME/.local/share/applications/desktopeffects-settings.desktop" \
        "$HOME/.local/share/icons/hicolor/scalable/apps/desktopeffects.svg"
  rm -rf "$HOME/.local/share/gnome-shell/extensions/$EXT_UUID"
  echo "Пользовательская установка desktopeffects удалена из ~/.local"
  exit 0
fi

detect_libc() {
  if [[ "$LIBC_OVERRIDE" != "auto" ]]; then
    echo "$LIBC_OVERRIDE"
    return
  fi
  if ls /lib/ld-musl-*.so.1 >/dev/null 2>&1 || ldd --version 2>&1 | grep -qi musl; then
    echo "musl"
  else
    echo "glibc"
  fi
}

check_glibc_version() {
  local ver
  ver="$(ldd --version 2>&1 | head -n1 | grep -oE '[0-9]+\.[0-9]+$' || true)"
  if [[ -n "$ver" ]]; then
    local major="${ver%%.*}"
    local minor="${ver#*.}"
    if (( major < 2 || (major == 2 && minor < 30) )); then
      echo "ПРЕДУПРЕЖДЕНИЕ: обнаружена glibc $ver, а данный glibc-бинарник требует GLIBC >= 2.30." >&2
    fi
  fi
}

TARGET_LIBC="$(detect_libc)"
SRC_BIN=""

if [[ "$TARGET_LIBC" == "musl" ]]; then
  if [[ -x "$ROOT_DIR/desktopeffects-musl" ]]; then
    SRC_BIN="$ROOT_DIR/desktopeffects-musl"
  else
    echo "Ошибка: не найден бинарник '$ROOT_DIR/desktopeffects-musl'" >&2
    exit 1
  fi
else
  check_glibc_version
  if [[ -x "$ROOT_DIR/desktopeffects-glibc" ]]; then
    SRC_BIN="$ROOT_DIR/desktopeffects-glibc"
  elif [[ -x "$ROOT_DIR/desktopeffects" ]]; then
    SRC_BIN="$ROOT_DIR/desktopeffects"
  else
    echo "Ошибка: не найден glibc-бинарник desktopeffects в $ROOT_DIR" >&2
    exit 1
  fi
fi

if [[ "$MODE" == "system" ]]; then
  if [[ "${EUID:-$(id -u)}" -ne 0 ]]; then
    echo "Подсказка: для --system обычно требуются права root (sudo ./install.sh --system)." >&2
  fi
  PREFIX="/usr"
  BIN_DST="$PREFIX/bin/desktopeffects"
  SHARE_DST="$PREFIX/share"
  EXT_DST="$SHARE_DST/gnome-shell/extensions/$EXT_UUID"
else
  BIN_DST="$HOME/.local/bin/desktopeffects"
  SHARE_DST="$HOME/.local/share"
  EXT_DST="$SHARE_DST/gnome-shell/extensions/$EXT_UUID"
fi

install -Dm755 "$SRC_BIN" "$BIN_DST"
install -Dm644 "$ROOT_DIR/assets/desktopeffects.svg" "$SHARE_DST/icons/hicolor/scalable/apps/desktopeffects.svg"
install -Dm644 "$ROOT_DIR/assets/desktopeffects.desktop" "$SHARE_DST/applications/desktopeffects.desktop"
install -Dm644 "$ROOT_DIR/assets/desktopeffects-settings.desktop" "$SHARE_DST/applications/desktopeffects-settings.desktop"
install -Dm644 "$ROOT_DIR/gnome-extension/metadata.json" "$EXT_DST/metadata.json"
install -Dm644 "$ROOT_DIR/gnome-extension/extension.js" "$EXT_DST/extension.js"

if [[ "$MODE" == "user" ]]; then
  sed -i "s|^Exec=desktopeffects$|Exec=$BIN_DST|" "$SHARE_DST/applications/desktopeffects.desktop"
  sed -i "s|^Exec=desktopeffects --settings$|Exec=$BIN_DST --settings|" "$SHARE_DST/applications/desktopeffects-settings.desktop"
fi

EXT_STATE="неизвестно (команда gnome-extensions не найдена)"
if command -v gnome-extensions >/dev/null 2>&1; then
  gnome-extensions enable "$EXT_UUID" >/dev/null 2>&1 || true
  if gnome-extensions info "$EXT_UUID" 2>/dev/null | grep -qE 'State: ACTIVE|Enabled: Yes'; then
    EXT_STATE="активно"
  else
    EXT_STATE="установлено, требуется перелогиниться в сессию GNOME"
  fi
fi

echo "============================================================"
echo "desktopeffects установлен ($MODE, libc: $TARGET_LIBC)"
echo "  Источник:   $SRC_BIN"
echo "  Бинарник:   $BIN_DST"
echo "  Расширение: $EXT_DST"
echo "  Статус расширения GNOME: $EXT_STATE"
echo "============================================================"
echo ""
echo "Особенности и дальнейшие шаги на GNOME Wayland:"
echo "  1. Если это ПЕРВАЯ установка расширения — один раз выйдите из сессии"
echo "     GNOME и войдите снова (GNOME Shell сканирует новые расширения при логине)."
echo "  2. После входа включите расширение:"
echo "       gnome-extensions enable $EXT_UUID"
echo "  3. Запустите оверлей в тестовом режиме с логами:"
echo "       $BIN_DST --debug"
echo "  4. Для открытия окна настроек (пока демон запущен):"
echo "       $BIN_DST --settings"
echo "     либо через иконку снежинки в верхней панели GNOME."
echo ""
echo "Замечания:"
echo "  - Требуется рабочий Vulkan-драйвер (libvulkan1 / vulkan-icd-loader + Mesa/NVIDIA)."
echo "  - При --user убедитесь, что ~/.local/bin добавлен в \$PATH."
