<div align="center">

<img src="assets/desktopeffects.svg" alt="desktopeffects logo" width="112" height="112" />

# desktopeffects [HARD WIP]

**GPU-ускоренный, клики-сквозной атмосферный оверлей со снегом и дождём для многомониторных рабочих столов.**

[ENG](README.md) · **RUS**

[![Release](https://img.shields.io/github/v/release/MKultra6969/desktopeffects?include_prereleases&style=for-the-badge&logo=github&color=58a6ff&label=Release)](https://github.com/MKultra6969/desktopeffects/releases)
[![License: WTFPL](https://img.shields.io/badge/License-WTFPL-brightgreen.svg?style=for-the-badge)](LICENSE)

![Linux](https://img.shields.io/badge/Linux-X11%20%7C%20KDE%20Wayland%20%7C%20GNOME%20Wayland-FCC624?style=flat-square&logo=linux&logoColor=black)
![Windows](https://img.shields.io/badge/Windows-Win32%20%28UNSTABLE%29-0078D6?style=flat-square&logo=windows&logoColor=white)
![macOS](https://img.shields.io/badge/macOS-Metal%20%28UNSTABLE%29-555555?style=flat-square&logo=apple&logoColor=white)


<br />

[![Download Release](https://img.shields.io/badge/%E2%AC%87%EF%B8%8F_Download_Release-1f6feb?style=for-the-badge)](https://github.com/MKultra6969/desktopeffects/releases)
[![Report a Bug](https://img.shields.io/badge/%F0%9F%90%9B_Report_Bug-d73a4a?style=for-the-badge)](https://github.com/MKultra6969/desktopeffects/issues/new?template=01-bug_report.yml)
[![Request Feature](https://img.shields.io/badge/%E2%9C%A8_Request_Feature-2ea44f?style=for-the-badge)](https://github.com/MKultra6969/desktopeffects/issues/new?template=02-feature_request.yml)
[![Platform Issue](https://img.shields.io/badge/%F0%9F%96%A5%EF%B8%8F_Compositor_%2F_Platform-8957e5?style=for-the-badge)](https://github.com/MKultra6969/desktopeffects/issues/new?template=03-platform_compositor.yml)
[![Perf & GPU](https://img.shields.io/badge/%E2%9A%A1_Perf_%2F_GPU_Issue-db6d28?style=for-the-badge)](https://github.com/MKultra6969/desktopeffects/issues/new?template=04-performance_gpu.yml)

<br />

[Возможности](#возможности) • [Поддержка платформ](#поддержка-платформ) • [Пресеты качества](#пресеты-качества) • [Установка](#установка) • [CLI и конфигурация](#cli-и-конфигурация) • [Планы](#планы) • [Лицензия](#лицензия)

<br />

<img src="assets/desktopeffects-preview.webp" alt="Оверлей desktopeffects в KDE Wayland" width="100%" />

<table>
  <tr>
    <td align="center" width="50%">
      <img src="assets/desktopeffects-snow.webp" alt="Снег, гирлянда и сосульки" width="100%" /><br />
      <sub><b>Снег</b> — объёмный снегопад, гирлянда и сосульки</sub>
    </td>
    <td align="center" width="50%">
      <img src="assets/desktopeffects-rain.webp" alt="Дождь и капли жидкого стекла" width="100%" /><br />
      <sub><b>Дождь и Liquid Glass</b> — струи дождя и преломляющие капли на стекле</sub>
    </td>
  </tr>
</table>

</div>

---

## Возможности

- **GPU-first симуляция (`wgpu` + WGSL):** compute- и render-пайплайны для падающих снежинок по слоям глубины, сугробов на подоконниках и краях экрана, сползающих лавинных шапок при быстром движении окон, сосулек, кристаллов инея, турбулентности ветра, взаимодействия с курсором, мглы метели и опционального оттенка по времени суток.
- **Интерактивные снежки:** нажмите Shift или ПКМ по сугробу, чтобы взять снежок (в KDE Wayland используется настраиваемое сочетание `Meta+Shift+B`), затем бросьте его — шар летит по дуге с пороховым следом и разбивается о подоконники или пол рабочего стола.
- **Дождь и жидкое стекло + смешивание сцен:** струи дождя, баллистические брызги, «дворник» курсора и капли жидкого стекла на окнах — работают отдельно или одновременно со снегом.
- **Клики-сквозной оверлей и поддержка нескольких мониторов:** независимые потоки рендера для каждого монитора со смешанной частотой обновления (например, `144 Гц` + `60 Гц` одновременно) и учётом DPI/дробного масштаба.
- **Перекрытие окон и умные политики ресурсов:**
  - Отслеживает стопку окон, чтобы снег накапливался на видимых верхних краях (с поддержкой скруглённых углов), скрывался за окнами выше и опадал при перемещении или закрытии окон.
  - **Adaptive Pace:** динамически меняет частоту кадров между спокойным, активным и интерактивным режимами, с опциональной паузой при блокировке экрана.
  - **Учёт полноэкранных приложений:** автоматически ставит на паузу или ограничивает FPS, когда активно полноэкранное приложение не из чёрного списка (с настраиваемыми чёрным и белым списками).
  - **Экономия батареи:** автоматически переключается на более лёгкий пресет (по умолчанию `Low`) при работе от батареи и возвращает предыдущий пресет при подключении к сети.
- **5 встроенных пресетов качества:** `Pentium`, `Low`, `Mid`, `High` и `SUPERMEGAULTRA` (плюс автоматический `Custom` при ручной настройке).
- **Лёгкий демон + GUI по запросу (`iced`):** фоновый демон с минимальным потреблением памяти; `desktopeffects --settings` открывает однократное нативное окно настроек через локальный IPC, а также поддерживает горячую перезагрузку `~/.config/desktopeffects/config.toml`.
- **Два языка интерфейса:** английский (`ENG`, по умолчанию) и русский (`RUS`) с переключением в окне настроек; меню системного трея и панели GNOME следуют этой же настройке.

---

## Поддержка платформ

| Бэкенд | Механизм оверлея | Отслеживание окон и курсора | Трей / панель |
| :--- | :--- | :--- | :--- |
| **Linux X11** | `x11rb` ARGB32 + XFixes/Shape для кликов насквозь | `_NET_CLIENT_LIST_STACKING`, RandR, `XIQueryPointer` | `StatusNotifierItem` (`ksni`) |
| **Linux KDE Wayland** | `wlr-layer-shell` | Временный рантайм-скрипт KWin через D-Bus (выгружается при выходе) | `StatusNotifierItem` (`ksni`) |
| **Linux GNOME Wayland** | `xdg-shell` + расширение GNOME Shell 45–50 | Встроенное D-Bus-расширение `GnomeBridge` (`desktopeffects@desktopeffects.org`) | Кнопка-снежинка в верхней панели (или AppIndicator) |
| **Windows 10 / 11 (`UNSTABLE`)** | Win32 клики насквозь + Direct3D 12 / DirectComposition | `EnumDisplayMonitors`, `EnumWindows`, `GetCursorPos` | Нативный системный трей + статус питания |
| **macOS 13+ (`UNSTABLE`)** | Клики-сквозной `NSPanel` + `CAMetalLayer` (Metal) | `NSScreen`, `CGWindowListCopyWindowInfo`, `NSEvent` | Строка меню (`NSStatusItem` / `tray-icon`) + статус питания `IOKit` |

> [!WARNING]
> Сборки для **Windows** и **macOS** имеют статус **UNSTABLE**. Основная платформа — Linux; готовые архивы для Windows (`x86_64`) и macOS (Universal `arm64` + `x86_64`) публикуются в GitHub Releases для тестирования, но могут содержать шероховатости и платформенные баги.

---

## Пресеты качества

| Пресет | Макс. FPS | Частиц / монитор | Ячейка сетки | Слои глубины | Октавы ветра | Порывы | Сосульки | Иней | Туман / метель | Оттенок времени | Сглаживание дрейфа |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :--- |
| `Pentium` | `30` | `1 500` | `8 px` | `1` | `0` | — | — | — | `0` | — | `Nearest` |
| `Low` | `60` | `5 000` | `4 px` | `2` | `1` | — | — | `Lv 1` | `0` | — | `Bilinear` |
| `Mid` | `60` | `15 000` | `3 px` | `3` | `2` | Да | `Lv 1` | `Lv 2` | `1` | — | `SmoothSdf` |
| `High` | `144` | `45 000` | `2 px` | `4` | `3` | Да | `Lv 2` | `Lv 2` | `2` | Да | `SmoothSpecular` |
| `SUPERMEGAULTRA` | Нативная | `150 000` | `1 px` | `5` | `4` | Да | `Lv 3` | `Lv 3` | `3` | Да | `SubpixelRim` |

---

## Установка

### 1. Готовые архивы релиза

Скачайте последний архив для вашей платформы из [**GitHub Releases**](https://github.com/MKultra6969/desktopeffects/releases):

#### Linux (`x86_64`: glibc и musl)

Каждый архив содержит бинарник **glibc (`>= 2.30`)** и **динамический musl** (для Alpine / Void musl / Chimera, так как Vulkan/Wayland/X11/xkbcommon загружаются через `dlopen`), а также расширение GNOME Shell и `.desktop`-файлы:

```bash
tar -xzf desktopeffects-*-linux-x86_64.tar.gz
cd desktopeffects-*-linux-x86_64
./install.sh          # установка в ~/.local (без sudo); --system для /usr; --uninstall для удаления
```

> [!IMPORTANT]
> **Первая настройка на GNOME Wayland (GNOME 45–50):**
> GNOME Shell сканирует новые расширения только при старте сессии. После `./install.sh` (или системной установки) один раз выйдите из сессии и войдите снова, затем включите расширение:
> ```bash
> gnome-extensions enable desktopeffects@desktopeffects.org
> ```

#### Windows (`x86_64`) — `UNSTABLE`

Скачайте `desktopeffects-*-windows-x86_64.zip`, распакуйте в любую папку и запустите `desktopeffects.exe` (или `desktopeffects.exe --settings`, чтобы открыть настройки).

#### macOS (Universal `arm64` + `x86_64`, macOS 13+) — `UNSTABLE`

Скачайте `desktopeffects-*-macos-universal.zip`, распакуйте и перенесите `DesktopEffects.app` в `/Applications`. Поскольку приложение пока подписано локальной (ad-hoc) подписью, перед первым запуском снимите атрибут карантина macOS:

```bash
xattr -cr /Applications/DesktopEffects.app
```

Затем откройте **DesktopEffects** из `/Applications` (значок снежинки появится в верхней строке меню; повторный запуск `DesktopEffects.app` открывает окно настроек).

### 2. Сборка из исходников

Требуются Rust-тулчейн (`rustup` / `cargo`, Rust 2024 edition), рабочий драйвер Vulkan (`libvulkan1` / `vulkan-icd-loader` + Mesa или NVIDIA) и `libxkbcommon`:

```bash
git clone https://github.com/MKultra6969/desktopeffects.git
cd desktopeffects
cargo build --release
```

Системная установка в Linux (бинарник, иконка, `.desktop`-ярлыки, XDG autostart и расширение GNOME Shell):

```bash
sudo bash packaging/install-linux.sh
```

Шаблоны пакетов для Arch (`PKGBUILD`), RPM (`.spec`) и Debian включены в `packaging/`.

---

## CLI и конфигурация

Запуск фонового демона оверлея:

```bash
desktopeffects
```

Открыть окно настроек (пока демон запущен):

```bash
desktopeffects --settings
```

### Опции CLI

| Флаг | Описание |
| :--- | :--- |
| `--settings` | Открыть нативное окно настроек на `iced` (фокусирует уже открытый экземпляр через IPC). |
| `--backend=<BACKEND>` | Принудительный бэкенд: `auto`, `x11`, `kde-wayland` (`kde`), `gnome-wayland` (`gnome`), `windows` (`win32`) или `macos` (`darwin`, `cocoa`, `metal`). |
| `--preset=<PRESET>` | Переопределить стартовый пресет: `pentium`, `low`, `mid`, `high` или `supermegaultra` (`ultra`). |
| `--debug` | Включить подробное `debug`-логирование и полупрозрачную диагностическую рамку. |
| `--diagnose` | Вывести диагностический отчёт о платформе и завершиться (`--diagnose-out=<PATH>` также сохранит его в файл). |
| `--version`, `-V` | Показать текущую версию. |
| `--check-update` | Проверить последний GitHub Release и сообщить о доступном обновлении. |
| `--update` | Скачать, проверить (`SHA-256`) и установить последний GitHub Release при наличии обновления. |
| `-h`, `--help` | Показать справку CLI. |

Конфигурация хранится в `~/.config/desktopeffects/config.toml`, поддерживает горячую перезагрузку и обновления в реальном времени из `--settings`.

### Обновления

Обновление ставится вручную: скачать новый release-архив (или сделать `git pull` и пересобрать), затем снова запустить `install.sh`. Конфигурация сохраняется.

Запущенный демон раз в 6 часов проверяет последний GitHub Release и при наличии новой версии показывает системное уведомление. Ручная проверка: `desktopeffects --check-update`.

---

## Разработка

Для сборки под Linux нужны заголовки ALSA для вывода звука: `sudo apt install libasound2-dev` в Debian/Ubuntu или `sudo dnf install alsa-lib-devel` в Fedora.

```bash
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

---

## Планы

- [x] Добавить английскую и русскую локализацию (`ENG` / `RUS`, английский по умолчанию)
- [ ] Переработать UI/UX настроек
- [ ] Добавить физическую ёлку с возможностью украшать, перетаскивать и бросать её по всем мониторам
- [x] Добавить возможность брать снежки из сугробов и бросать их
- [x] Переработать/улучшить эффект стекла на окнах в режиме дождя

---

## Сделано с помощью

- [`wgpu`](https://wgpu.rs/) — кроссплатформенная GPU-абстракция и WGSL-шейдеры
- [`iced`](https://iced.rs/) — нативная кроссплатформенная GUI-библиотека для Rust
- [`smithay-client-toolkit`](https://github.com/Smithay/client-toolkit) и [`wayland-rs`](https://github.com/Smithay/wayland-rs) — Wayland-биндинги и `wlr-layer-shell`
- [`x11rb`](https://github.com/psychon/x11rb) — чистые Rust-биндинги протокола X11
- [`zbus`](https://dbus2.github.io/zbus/) и [`ksni`](https://github.com/iovxw/ksni) — D-Bus и системный трей StatusNotifierItem

---

## Участники

- [@rydsu](https://github.com/rydsu) — UI/UX настроек: минималистичный редизайн, плавающая панель сохранения, IPC/обновления, анимации и `DESIGN.md`.
- [@kexol](https://github.com/kexol) — исправления Windows-оверлея, live-настройки, паритет трея, hotplug мониторов и DirectComposition.
- [@kiwrwby](https://github.com/kiwrwby) — исправление гостинга льда на macOS (рендер desktop ice ниже окон).
- [@MKultra6969](https://github.com/MKultra6969) — архитектура проекта, GPU-симуляция, рендеринг, платформенные бэкенды и релизы.

---

## Благодарности

- [`Snowhush`](https://github.com/mbezruchko/Snowhush) — независимый проект снега/атмосферы для рабочего стола, обнаруженный после того, как `desktopeffects` уже был начат. Его подходы к сугробам на окнах, каплям дождя и жидкому стеклу использовались как ориентир для улучшения этого проекта. `desktopeffects` не является форком `Snowhush` и не создавался на его основе.
- [`WinterOverlay`](https://github.com/mihailkotovski/WinterOverlay) — независимый нативный проект зимнего оверлея для рабочего стола Windows, изученный после того, как `desktopeffects` уже был начат. Его подходы к интерактивным сосулькам, угловому обледенению с таянием от курсора, гирлянде с подсветкой, фейерверкам при клике, звуковым эффектам, а также улучшения снегопада и взаимодействия со снегом использовались как ориентир для развития этого проекта. `desktopeffects` не является форком `WinterOverlay` и не создавался на его основе.

---

## Лицензия

Распространяется под [**WTFPL — Do What The Fuck You Want To Public License (Version 2)**](LICENSE).
