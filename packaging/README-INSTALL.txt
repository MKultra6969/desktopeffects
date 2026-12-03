desktopeffects 0.1.0 — Linux x86_64 bundle (glibc + musl)
================================================================

Что внутри:
- desktopeffects           — glibc-бинарник (x86_64, GLIBC >= 2.30)
- desktopeffects-musl      — динамический musl-бинарник (Alpine / Void musl / Chimera)
- install.sh               — установщик с автоопределением glibc/musl
- gnome-extension/         — расширение GNOME Shell 45–50
- assets/                  — .desktop-ярлыки и SVG-иконка

Один и тот же бинарник поддерживает:
- X11;
- KDE Wayland (KWin-скрипт загружается автоматически);
- GNOME Wayland (через расширение GNOME Shell).

Установка:
  ./install.sh                 # в ~/.local, без sudo
  sudo ./install.sh --system   # в /usr
  ./install.sh --uninstall     # удалить пользовательскую установку

glibc / musl:
- desktopeffects собран на Debian 11 (требует GLIBC >= 2.30:
  Ubuntu 20.04+, Debian 11+, Fedora, Arch, Mint и др.).
- desktopeffects-musl собран в Alpine с -C target-feature=-crt-static,
  так как Vulkan/Wayland/X11/xkbcommon загружаются через dlopen.
- install.sh сам выбирает нужный бинарник (или --libc=glibc|musl).

GNOME Wayland — после ПЕРВОЙ установки:
  1. Выйдите из сессии GNOME и войдите снова (один раз).
  2. Выполните: gnome-extensions enable desktopeffects@desktopeffects.org
  3. Запустите: desktopeffects

KDE Wayland / X11:
  1. Запустите: desktopeffects
  2. Настройки: desktopeffects --settings

Запуск напрямую без установки:
  ./desktopeffects --debug
  ./desktopeffects-musl --debug

Обновления:
  desktopeffects --check-update
  Новый релиз ставится повторным запуском install.sh; конфигурация сохраняется.

Если что-то пошло не так — пришлите вывод:
  desktopeffects --debug 2>&1 | tee desktopeffects.log
  echo "SESSION=$XDG_SESSION_TYPE DESKTOP=$XDG_CURRENT_DESKTOP"
