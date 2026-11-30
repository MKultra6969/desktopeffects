desktopeffects — тестовая сборка под GNOME (Linux x86_64, glibc + musl)
===========================================================================

Что внутри:
- desktopeffects           — бинарник для glibc-дистрибутивов (x86_64, GLIBC >= 2.30)
- desktopeffects-musl      — динамический musl-бинарник (Alpine / Void musl / Chimera)
- install.sh               — установщик с автоопределением glibc/musl и настройкой GNOME
- gnome-extension/         — расширение GNOME Shell 45–50 (desktopeffects@desktopeffects.org)
- assets/                  — .desktop-ярлыки и SVG-иконка

Про glibc и musl:
- desktopeffects (glibc) собран на Debian 11 (требует GLIBC >= 2.30: Ubuntu 20.04+,
  Debian 11+, Fedora, Arch, Mint и др.).
- desktopeffects-musl собран в Alpine с -C target-feature=-crt-static (динамический musl),
  т.к. Vulkan/Wayland/X11/xkbcommon загружаются через dlopen.
- ./install.sh автоматически выбирает нужный бинарник (или --libc=glibc / --libc=musl).

Быстрая установка в ~/.local (без sudo):
  ./install.sh

  После ПЕРВОЙ установки на GNOME Wayland:
  1. Выйдите из сессии GNOME и войдите снова (один раз).
  2. Выполните: gnome-extensions enable desktopeffects@desktopeffects.org
  3. Запустите: ~/.local/bin/desktopeffects --debug

Запуск напрямую без установки:
  ./desktopeffects --debug        # для glibc
  ./desktopeffects-musl --debug   # для musl

Управление и настройки:
- Кнопка снежинки в верхней панели GNOME (или трей при наличии AppIndicator)
- Или командой (пока демон запущен):
    ./desktopeffects --settings

Если что-то пойдёт не так — пришлите вывод:
  ./desktopeffects --debug 2>&1 | tee desktopeffects.log
  gnome-extensions info desktopeffects@desktopeffects.org
  echo "SESSION=$XDG_SESSION_TYPE DESKTOP=$XDG_CURRENT_DESKTOP"
