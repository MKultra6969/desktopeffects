# `desktopeffects` — Генеральный архитектурный план разработки

## 1. Цели и ключевые принципы

**`desktopeffects`** — нативный, аппаратно-ускоренный (GPU-first) оверлей для рабочего стола на Rust без WebView, Electron и прочих браузерных движков.

### Главные требования:
1. **Приоритет платформ:**
   - **Этап 1 (MVP -> v1.0):** Linux «из коробки» для **X11**, **KDE Plasma (X11 и Wayland)** и **GNOME (Wayland, версии 45–50+)**.
   - **Этап 2:** Windows 10/11 (DX12/Vulkan + Win32 API).
2. **Нулевая нагрузка на CPU в фоне:** вся симуляция частиц, коллизий, сугробов, ветра, осыпания, таяния и сосулек выполняется на GPU через **WGSL Compute Shaders** (`wgpu` с приоритетом Vulkan на Linux).
3. **Физический снег и окклюзия окон:**
   - Учёт Z-порядка окон: если верхнее окно перекрывает нижнее, отображается только видимая часть снега.
   - Физика накопления: образование сугробов на верхних гранях окон и краях экрана, лавинное осыпание при переполнении краёв, сдувание ветром, таяние, образование сосулек и инея, лёгкая дымка/вьюга, опциональная реакция на время суток.
   - Интерактивность: курсор мыши раздувает падающие снежинки и смахивает сугробы; при перетаскивании окна снег едет вместе с ним (или осыпается при резком движении); при закрытии/сворачивании окна снег физически осыпается вниз.
4. **Гетерогенная мультимониторность (144 Гц + 60 Гц):** одинаковая физическая скорость снега (нормализация по `dt` и DPI/Scale Factor) без фризов и блокировки быстрого монитора о VSync медленного.
5. **Умное управление ресурсами (стиль Wallpaper Engine):**
   - Автоматическая реакция на полноэкранные приложения/игры (`Pause` / `ReduceFps` / `Ignore`) + настраиваемые чёрный/белый списки приложений.
   - Режим батареи: автоматическое понижение пресета при отключении от сети + системное уведомление (отключаемая опция).
6. **Нативный UI и кастомизация:**
   - Иконка в системном трее (и нативная кнопка в панели GNOME при отсутствии AppIndicator) + окно настроек на **`iced`** с мгновенным (live) применением параметров.
   - Пресеты графики: `Pentium`, `Low`, `Mid`, `High`, `SUPERMEGAULTRA` (+ `Custom`).
7. **Будущее расширение (сакура и др.):** без жёсткой плагинной системы/ограничивающих трейтов — разделение на **общую инфраструктуру ядра** (платформа, окна, рендер, трекинг, конфиг, IPC) и **независимые модули сцен** (первый модуль — `snow`).

---

## 2. Процессная архитектура (Daemon + On-Demand UI)

**Критическое архитектурное решение:** GUI-фреймворк `iced` управляет собственным `winit` event loop'ом, который конфликтует с многооконным / `layer-shell` оверлеем, а также держит в памяти UI-ресурсы и шрифты, даже если окно скрыто.

Поэтому приложение состоит из **одного бинарника `desktopeffects`**, работающего в двух режимах:
1. **Режим демона (`desktopeffects` без флагов):**
   - Поднимает системный трей / индикатор, монитор питания, трекер окон/курсора, `wgpu` оверлеи на всех мониторах и локальный IPC-сервер (Unix Domain Socket `/run/user/$UID/desktopeffects.sock` на Linux / Named Pipe на Windows).
   - Потребляет минимум RAM (~15–30 MB), не содержит UI-аллокаций `iced`.
2. **Режим настроек (`desktopeffects --settings`):**
   - Запускается как дочерний процесс по клику в трее «Настройки» (или вручную пользователем; при повторном вызове фокусирует существующее окно через IPC).
   - Поднимает нативное окно на `iced`, читает текущую конфигурацию и транслирует изменения (слайдеры, пресеты) демону в реальном времени по IPC.
   - При закрытии окна настроек дочерний процесс завершается — **0 MB накладных расходов UI в фоне**.

---

## 3. Структура Cargo Workspace

```text
desktopeffects/
├── Cargo.toml                  # Workspace root
├── config/
│   └── default_presets.toml    # Дефолтные пресеты (Pentium .. SUPERMEGAULTRA)
├── crates/
│   ├── de-core/                # Типы данных, Config (TOML), Presets, Math, IPC-протокол
│   ├── de-platform/            # ОС-бэкенды: Overlay, WindowTracker, Cursor, Power, Tray, Notify
│   │   ├── src/linux/
│   │   │   ├── detect.rs       # Автоопределение сессии: X11 / KDE Wayland / GNOME Wayland
│   │   │   ├── x11.rs          # x11rb: оверлей, ARGB32, XFixes, RandR, XInput2, stacking
│   │   │   ├── wayland_kde.rs  # smithay-client-toolkit (layer-shell) + KWin D-Bus bridge
│   │   │   ├── kwin_script.js  # Встраиваемый event-driven KWin JS скрипт
│   │   │   ├── gnome_wayland.rs # xdg_toplevel + empty input region + GnomeBridge D-Bus
│   │   │   ├── gnome_extension/ # Встроенное расширение GNOME Shell (ESM, GNOME 45–50+)
│   │   │   │   ├── metadata.json
│   │   │   │   └── extension.js
│   │   │   ├── power.rs        # UPower D-Bus (OnBattery)
│   │   │   └── tray.rs         # ksni (StatusNotifierItem) + fallback на панель GNOME
│   │   └── src/windows/        # Заглушки + контракты для этапа Windows (Win32 + tray-icon)
│   ├── de-render/              # wgpu Device/Queue, SurfaceManager (мультимонитор), ресурсы
│   ├── de-scene-snow/          # Вся WGSL-симуляция и рендер снега, сугробов, сосулек, инея
│   │   └── shaders/
│   │       ├── window_mask.wgsl    # Растеризация видимых окон и Z-order окклюзии
│   │       ├── snow_grid.wgsl      # Cellular automata: накопление, осыпание, таяние, перенос
│   │       ├── particles.wgsl      # Compute: ветер, турбулентность, курсор, коллизии
│   │       ├── icicles_frost.wgsl  # Рост сосулек под окнами и иней по краям
│   │       └── composite.wgsl      # Финальный рендер (боке/стилизованный снег, туман, тинт)
│   └── de-ui/                  # Нативное окно настроек на iced
└── src/
    └── main.rs                 # Точка входа (dispatch daemon / --settings), сигналы, логи
```

---

## 4. Стек крейтов (проверить актуальные совместимые версии через `cargo`)

- **GPU / Математика:** `wgpu`, `bytemuck`, `glam`, `raw-window-handle`
- **UI & Трей:** `iced`, `ksni` (Linux StatusNotifierItem), `notify-rust` (Linux уведомления), `tray-icon` (Windows этап)
- **Linux X11:** `x11rb` (фичи: `xfixes`, `randr`, `xinput`, `render`, `composite`, `shape`)
- **Linux Wayland + D-Bus:** `smithay-client-toolkit`, `wayland-client`, `zbus` (для KWin Scripting, GNOME Bridge и UPower)
- **Асинхронность и IPC:** `tokio` (для D-Bus/IPC/таймеров в отдельном потоке от рендера или с `calloop`), `interprocess` (или `tokio::net::UnixListener`)
- **Конфиг и утилиты:** `serde`, `serde_json`, `toml`, `directories`, `tracing`, `tracing-subscriber`, `anyhow`, `thiserror`, `signal-hook`

---

## 5. Платформенная подсистема (`de-platform`)

### 5.1. Общие модели данных (`de-core`)
```rust
pub struct MonitorInfo {
    pub id: u64,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,          // физические пиксели
    pub height: u32,
    pub scale_factor: f32,   // DPI / fractional scaling
    pub refresh_hz: f32,
}

pub struct WindowRect {
    pub id: u64,             // стабильный ID окна (XID на X11, internalId/uuid на KWin/GNOME)
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub z_order: u32,        // 0 = самое нижнее, max = самое верхнее
    pub is_minimized: bool,
    pub is_fullscreen: bool,
    pub is_desktop_or_panel: bool, // исключать из триггеров fullscreen (panel, desktop)
    pub app_class: String,   // WM_CLASS / resourceClass / wm_class (для чёрного/белого списка)
}

pub struct CursorState {
    pub x: f32,              // глобальные координаты рабочего стола
    pub y: f32,
    pub vx: f32,             // скорость (px/sec) для расчёта импульса на снег
    pub vy: f32,
}
```

### 5.2. Определение окружения (`linux/detect.rs`)
При старте демон выбирает бэкенд по переменным `XDG_SESSION_TYPE` и `XDG_CURRENT_DESKTOP` (с возможностью переопределения через флаг `--backend=x11|kde-wayland|gnome-wayland`):
- `X11` (включая KDE X11 и старый GNOME X11) -> `x11.rs`
- `Wayland` + `KDE` -> `wayland_kde.rs`
- `Wayland` + `GNOME` -> `gnome_wayland.rs`

### 5.3. Бэкенд Linux X11 (`x11.rs`)
1. **Оверлей-окно на каждый монитор:**
   - **КРИТИЧНО:** Явно выбрать `32-bit TrueColor ARGB Visual` (глубина 32, не 24!) и создать `Colormap`, иначе `wgpu` не увидит прозрачный `CompositeAlphaMode` и фон будет чёрным.
   - Установить `override_redirect = true` (плюс `_NET_WM_WINDOW_TYPE_DOCK`, `_NET_WM_STATE_ABOVE`, `_NET_WM_STATE_STICKY`, `_NET_WM_STATE_SKIP_TASKBAR`, `_NET_WM_STATE_SKIP_PAGER`).
   - Проброс кликов: `x11rb::protocol::xfixes::create_region` с пустым списком прямоугольников -> `set_window_shape_region(Shape::INPUT)`.
2. **Трекинг окон:**
   - Подписка на `PropertyNotify` корневого окна (`_NET_CLIENT_LIST_STACKING`, `_NET_ACTIVE_WINDOW`) и `ConfigureNotify` отслеживаемых окон (event-driven, без агрессивного поллинга).
   - Для каждого окна: геометрия через `translate_coordinates` в root space + проверка `_NET_WM_STATE` (`_NET_WM_STATE_HIDDEN`, `_NET_WM_STATE_FULLSCREEN`) и `_NET_WM_WINDOW_TYPE`.
3. **Трекинг курсора:**
   - `XInput2` (`XI_RawMotion` на root window) — мгновенное получение позиции/дельт мыши без перехвата фокуса.

### 5.4. Бэкенд Linux KDE Wayland (`wayland_kde.rs`)
1. **Оверлей:**
   - `smithay-client-toolkit` + `zwlr_layer_shell_v1`:
     - Создаётся `LayerSurface` на каждый `wl_output` (`Layer::Overlay`, `Anchor::TOP | BOTTOM | LEFT | RIGHT`, `exclusive_zone(-1)`, `KeyboardInteractivity::None`).
     - Пустой `wl_region` передаётся в `wl_surface.set_input_region` (полный click-through).
     - Поддержка `wp_fractional_scale_v1` и `wp_viewporter` (или `wl_output.scale`).
2. **KWin D-Bus Bridge (без поллинга `journalctl`):**
   - При старте демон регистрирует D-Bus объект `org.desktopeffects.KWinBridge` (через `zbus`).
   - Загружает через `org.kde.kwin.Scripting.loadScript` (и запускает через `org.kde.kwin.Script.run`) один **постоянный event-driven JS-скрипт** с уникальным именем (`desktopeffects_bridge`).
   - Скрипт подписывается на `windowAdded`, `windowRemoved`, `stackingOrderChanged`, `cursorPosChanged` и на каждом окне на `frameGeometryChanged`, `minimizedChanged`, `fullScreenChanged`.
   - При изменениях (с лёгким throttle ~60 Гц для драга/курсора) скрипт вызывает `callDBus("org.desktopeffects.KWinBridge", "/Bridge", "org.desktopeffects.KWinBridge", "UpdateState", payloadJson)`.
   - **КРИТИЧНО (Cleanup):** Обязательная выгрузка скрипта (`unloadScript` / `stop`) при `Drop`, `SIGINT`, `SIGTERM`, а также проверка и выгрузка зависшего `desktopeffects_bridge` при запуске после возможного краша.

### 5.5. Бэкенд Linux GNOME Wayland (`gnome_wayland.rs` + `gnome_extension/`)
Так как GNOME Mutter не поддерживает `wlr-layer-shell`, а в GNOME 50+ удалён X11, используется встроенное легковесное расширение GNOME Shell (ESM, GNOME 45–50+):
1. **Автоустановка «из коробки»:**
   - Файлы `metadata.json` (`uuid: "desktopeffects@desktopeffects.org"`, `shell-version: ["45", "46", "47", "48", "49", "50"]`) и `extension.js` (~150–200 строк GJS) встраиваются в бинарник через `include_str!`.
   - При запуске на GNOME демон сверяет версию установленного расширения в `~/.local/share/gnome-shell/extensions/desktopeffects@desktopeffects.org/` (а для системных пакетов `.deb`/`.rpm` оно также ставится в `/usr/share/gnome-shell/extensions/`), при необходимости записывает файлы и вызывает `gnome-extensions enable desktopeffects@desktopeffects.org`.
   - Если расширение установлено впервые в уже активной Wayland-сессии (GNOME Shell кэширует список расширений при логине), демон показывает одноразовое системное уведомление и плашку в UI о необходимости один раз перелогиниться.
2. **Оверлей (`gnome_wayland.rs`):**
   - `wgpu` рендерит в прозрачные `xdg_toplevel` поверхности (по одной на монитор) через `smithay-client-toolkit` / `wayland-client` с уникальным `app_id` (`org.desktopeffects.overlay`) и `title` (`desktopeffects-overlay-<monitor_name>`).
   - Клиент передаёт пустой `wl_region` в `wl_surface.set_input_region` для полного click-through.
   - Расширение `extension.js` отслеживает появление окон с `wm_class / app_id == "org.desktopeffects.overlay"`, переводит их в `make_above()`, `stick()`, позиционирует на нужный монитор (`move_resize_frame`), выставляет `skip_taskbar`, исключает из `Alt+Tab` / Overview и задаёт `actor.reactive = false`. *(Опционально: размещение актёра в `global.top_window_group` / `Main.uiGroup` для падения снега поверх верхней панели GNOME).*
3. **Трекер окон, курсора и индикатор (`GnomeBridge`):**
   - `extension.js` подписывается на `global.display` (`window-created`, `restacked`), `MetaWindow` (`position-changed`, `size-changed`, `notify::minimized`, `notify::fullscreen`) и `global.get_pointer()`, отправляя с лёгким throttle (~60 Гц) `WindowRect` (с точным Z-order из `global.get_window_actors()`) и `CursorState` по D-Bus в `org.desktopeffects.GnomeBridge`.
   - Если в GNOME не запущен `StatusNotifierWatcher` (нет `AppIndicator`), расширение автоматически добавляет `PanelMenu.Button` в верхнюю панель GNOME с управлением паузой, пресетами и открытием `--settings` по D-Bus.

### 5.6. Трей и питание (`tray.rs`, `power.rs`)
- **Трей (`ksni`):** Запускается с retry + экспоненциальным backoff (на случай автозапуска, когда `StatusNotifierWatcher` ещё не поднялся — не делать `.unwrap()`). Если `StatusNotifierWatcher` не найден на GNOME, управление делегируется кнопке расширения в верхней панели. Меню:
  - Вкл / Пауза
  - Быстрый выбор пресета (`Pentium` .. `SUPERMEGAULTRA`)
  - Открыть настройки (`--settings`)
  - Перезагрузить конфиг / Выход
- **Питание (`power.rs`):** Подписка через `zbus` на `org.freedesktop.UPower` (`OnBattery` property changed). При переходе на батарею — сохранение текущего пресета в память, переключение на battery-пресет (из настроек), отправка уведомления через `notify-rust`. При возврате на AC — восстановление пресета.

---

## 6. Графический конвейер и симуляция (`de-render` + `de-scene-snow`)

### 6.1. Решение проблемы 144 Гц + 60 Гц в `wgpu`
**Ловушка:** Если в одном цикле последовательно вызывать `surface.get_current_texture()` + `present()` с `PresentMode::Fifo` для 144 Гц и 60 Гц мониторов, весь цикл замедлится до 60 FPS.
**Решение:**
- Единый `wgpu::Device` и `wgpu::Queue` (`Arc<Device>`, `Arc<Queue>`).
- Независимый ритм представления на каждый монитор: приоритетно `PresentMode::Mailbox` (если поддерживается драйвером), иначе отдельные render-потоки на каждый монитор или неблокирующий scheduler по `target_frame_time` монитора, читающий единое актуальное состояние сцены.
- Физика симуляции шагает с `dt` (clamped до `0.05s` против спайков), все скорости хранятся в **логических пикселях/сек** (умножаются на `scale_factor` при растеризации), поэтому визуально снег падает с одинаковой скоростью на мониторах с разным DPI и герцовкой.
- **Прозрачность Swapchain:** Выбирать из `surface.get_capabilities(&adapter).alpha_modes` приоритетно `PreMultiplied`, затем `PostMultiplied`. В `composite.wgsl` выводить строго **premultiplied alpha** (`vec4(rgb * alpha, alpha)`), если выбран `PreMultiplied`.

### 6.2. Алгоритм окклюзии окон и «живого» снега
Для каждого монитора (в его локальных координатах) симуляция использует сетку низкого/среднего разрешения (ячейка `1x1` .. `8x8` px в зависимости от пресета — экономия памяти и GPU в 4–64 раза при гладкой интерполяции на рендере):

1. **Pass 1 — Карта видимости окон (`window_mask.wgsl`):**
   - На GPU передаётся отсортированный по `z_order` массив видимых `WindowRect`.
   - Заполняется текстура `WindowMaskTex`:
     - `owner_id`: ID самого верхнего окна, покрывающего ячейку (`0` = пустой рабочий стол, `u32::MAX` = панель/низ экрана).
     - `is_surface`: является ли ячейка *верхней кромкой* видимого окна (сюда садится снег).
     - `is_bottom_edge`: *нижняя кромка* видимого окна (для роста сосулек).
2. **Pass 2 — Перенос снега с двигающимися окнами + отрыв при закрытии (`snow_grid.wgsl` этап А):**
   - Сравнивается `WindowDelta` (сдвиг `(dx, dy)` для каждого `owner_id` с прошлого кадра).
   - Плавный сдвиг: ячейки снега, принадлежащие `owner_id`, смещаются на `(dx, dy)` в ping-pong буфер.
   - Резкая тряска (ускорение выше порога) ИЛИ исчезновение/сворачивание окна: снег из этих ячеек записывается в ring-buffer спавна падающих частиц — сугроб физически осыпается вниз.
   - Перекрытие другим окном: снег под верхним окном не уничтожается мгновенно, но при рендере маскируется по `WindowMaskTex.owner_id == snow_owner_id`, благодаря чему **отображается только видимая часть снега**.
3. **Pass 3 — Клеточный автомат сугробов (`snow_grid.wgsl` этап Б):**
   - Ячейка хранит: `mass`, `wetness`, `owner_id`.
   - **Осыпание (лавина):** при превышении `angle_of_repose` с соседями снег перетекает вбок; на краю окна срывается вниз в частицы.
   - **Ветер:** порывы ветра сдвигают верхний слой сугроба и срывают часть массы в частицы.
   - **Таяние:** со временем `mass` медленно уменьшается (скорость настраивается), подпитывая сосульки.
   - **Курсор:** пропорционально скорости мыши `(vx, vy)` выбивает снег из сугроба в активные частицы с начальным импульсом курсора.
4. **Pass 4 — Симуляция падающих частиц (`particles.wgsl`):**
   - Буфер `Particle { pos, vel, z_depth, size, rotation, spin, style_id, life, flags }`.
   - Силы: гравитация, глобальный ветер + 2D Curl/Simplex noise (вьюга), вихревое отталкивание от курсора.
   - **Коллизия:** попадание в `is_surface` (верхняя кромка видимого окна или низ экрана) с вероятностью `stickiness` добавляет массу в `snow_grid` и респавнит частицу сверху.
5. **Pass 5 — Сосульки и иней (`icicles_frost.wgsl`):**
   - **Сосульки:** при таянии сугроба на окне под кромкой (`is_bottom_edge` / край) растут сосульки; при сдвиге окна ломаются и падают.
   - **Иней:** процедурная кристаллизация (Voronoi/FBM-маска) по краям монитора, интенсивность зависит от мороза/вьюги.
6. **Pass 6 — Композитинг (`composite.wgsl`):**
   - Рендеринг снежинок (instanced quads): плавный микс **2 стилей** (мягкое реалистичное боке с размытием <-> чёткая 6-лучевая стилизованная снежинка).
   - Рендеринг сугробов из `snow_grid` с мягкой кромкой/подповерхностным блеском, строго маскированный видимостью `owner_id`.
   - Лёгкая дымка/вьюга и опциональный time-of-day цветовой тинт.

---

### 6.3. Desktop Ice на macOS

На macOS Desktop Ice рисуется в отдельной панели между обоями и значками рабочего стола. WindowServer перекрывает лёд окнами приложений при композиции кадра. Координаты окон по-прежнему нужны для снежных шапок и проверки царапания льда под курсором. Обе поверхности принадлежат одному рендер-потоку монитора и используют одну симуляцию. Если нижняя поверхность недоступна при запуске, лёд рисуется в верхней панели с вырезами по окнам.

В Desktop Ice рисунок кристаллов хранится в GPU-текстуре монитора. Изменение размеров или масштаба монитора пересоздаёт кэш. Рост, царапины, блики и смешивание с размытыми обоями рассчитываются в кадре поверх готового рисунка.

## 7. Пресеты графики и целевые ресурсы

Базовый ориентир для **`Mid`**: встройка уровня Intel Iris Xe / AMD Radeon Vega (ноутбук), 60 FPS при **< 3–5% GPU** и **< 1% CPU**.

| Параметр | `Pentium` | `Low` | `Mid` | `High` | `SUPERMEGAULTRA` |
|---|---|---|---|---|---|
| **Целевой макс. FPS** | 30 | 60 | 60 / Native | Native (до 144) | Native (без лимита) |
| **Макс. частиц (на монитор)** | 1 500 | 5 000 | 15 000 | 45 000 | 150 000+ |
| **Шаг сетки сугробов** | 8x8 px | 4x4 px | 3x3 px | 2x2 px | 1x1 px |
| **Слои глубины / Боке** | 1 слой (простой) | 2 слоя | 3 слоя + мягкость | 4 слоя + DOF боке | 5 слоёв + Full DOF |
| **Турбулентность ветра** | Синусоида | 1 октава | 2 октавы Curl | 3 октавы Curl | 4 октавы + порывы |
| **Сосульки и иней** | Выкл | Только иней (простой) | Иней + сосульки | Детальные + капли | Полный кристалл-шейдер |
| **Дымка / Вьюга / Тинт** | Выкл | Выкл | Лёгкая дымка | Вьюга + Тинт | Объёмный туман + Тинт |
| **Сглаживание сугробов** | Nearest | Bilinear | Smooth SDF edge | Smooth + Specular | Subpixel + Rim Light |

---

## 8. Конфигурация и Настройки (`de-core` + `de-ui` на `iced`)

### 8.1. Конфиг (`~/.config/desktopeffects/config.toml`)
- `active_preset`: `Pentium | Low | Mid | High | SuperMegaUltra | Custom`
- `snow`: интенсивность, размер снежинок, стиль (реализм <-> стилизация), сила/направление ветра, порывистость, накопление, макс. высота сугробов, осыпаемость, таяние, радиус/сила курсора, отряхивание окнами, сосульки (on/off + длина), иней (on/off + плотность), туман/вьюга, time-of-day.
- `performance`:
  - `fps_cap` (0 = авто/герцовка монитора)
  - `fullscreen_action`: `Pause | ReduceFps(u32) | Ignore`
  - `fullscreen_blacklist`: список `app_class` исключений
  - `battery_saver_enabled`: `bool`
  - `battery_preset`: пресет на батарее (по умолчанию `Low` или `Pentium`)
  - `battery_notify`: `bool`
- `monitors`: per-monitor overrides (вкл/выкл на конкретном мониторе).

### 8.2. Окно настроек (`iced`)
Вкладки (Elm-архитектура: `State` / `Message` / `update` / `view`):
1. **Пресеты и Общее:** выбор из 5 пресетов + карточка статуса (FPS, активные мониторы, батарея, бэкенд X11 / KDE Wayland / GNOME Wayland, статус GNOME-расширения если применимо).
2. **Физика и Визуал снега:** сгруппированные слайдеры с live-обновлением через IPC + «Сбросить к пресету».
3. **Атмосфера (Зимние эффекты):** иней, сосульки, вьюга/туман, time-of-day.
4. **Производительность и Правила:** поведение в полноэкранных приложениях/играх, список исключений (с кнопкой «Выбрать из открытых окон» — список берётся из трекера по IPC), режим батареи, мониторы.

---

## 9. Поэтапный план реализации (Milestones для агента)

### Milestone 0: Каркас Workspace и Core
- **Задачи:** Создать workspace (`de-core`, `de-platform`, `de-render`, `de-scene-snow`, `de-ui`, binary). Реализовать `Config` (`serde` + `toml` + XDG paths), таблицу пресетов, структуры `MonitorInfo` / `WindowRect` / `CursorState` и локальный IPC-протокол.
- **Критерий приёмки:** `cargo check --workspace` и unit-тесты сериализации/пресетов проходят.

### Milestone 1: Прозрачный click-through оверлей + `wgpu` (X11 + KDE Wayland + GNOME Wayland)
- **Задачи:**
  - Реализовать `detect.rs` и `x11.rs` (32-bit ARGB visual, `override_redirect`, XFixes пустая input shape, RandR мониторы).
  - Реализовать `wayland_kde.rs` (`smithay-client-toolkit` + `wlr-layer-shell`, `wl_output`, пустой `wl_region`).
  - Реализовать `gnome_wayland.rs` + `gnome_extension/` (`xdg_toplevel` + пустой `wl_region`, автоустановка расширения `desktopeffects@desktopeffects.org`, `make_above`/`stick`/`move_resize_frame`/`reactive = false`, уведомление о релогине при первой установке).
  - Инициализировать `de-render` (`wgpu` с Vulkan, выбор `PreMultiplied`/`PostMultiplied` alpha, независимый рендер на каждый монитор).
- **Критерий приёмки:** На X11, KDE Wayland и GNOME Wayland отображается прозрачный оверлей на всех мониторах (в т.ч. 144 Гц + 60 Гц), клики свободно проходят в окна под ним, в `Alt+Tab` и Overview оверлея нет.

### Milestone 2: Трекер окон (Z-order), курсор, пауза и батарея
- **Задачи:**
  - Реализовать трекинг `stackingOrder` + геометрии окон + `is_fullscreen`/`is_minimized` на X11 (`x11rb`), KDE Wayland (`KWinBridge` D-Bus + авто-выгрузка `kwin_script.js`) и GNOME Wayland (`GnomeBridge` D-Bus в `extension.js`).
  - Реализовать трекинг курсора (`XInput2` на X11, `workspace.cursorPos` в KDE, `global.get_pointer()` в GNOME).
  - Подключить `ksni` трей (с fallback-кнопкой в верхней панели GNOME, если нет AppIndicator) и `power.rs` (UPower D-Bus + `notify-rust`).
  - Реализовать машину состояний Fullscreen (`Pause` / `ReduceFps` / `Ignore`) и Battery Saver.
- **Критерий приёмки:** В debug-режиме логи/оверлей корректно определяют видимые части окон с учётом перекрытий, реагируют на фуллскрин-окно и показывают трей/индикатор на KDE, X11 и GNOME.

### Milestone 3: GPU-симуляция базового снега и сугробов (`de-scene-snow`)
- **Задачи:**
  - Написать WGSL-шейдеры `window_mask.wgsl`, `particles.wgsl`, `snow_grid.wgsl`, `composite.wgsl`.
  - Реализовать накопление снега на верхних гранях окон, маскирование перекрытых частей (`owner_id`), падение частиц с нормализацией по `dt` и `scale_factor`.
  - Реализовать оба стиля снежинок (реалистичный боке + стилизованный) и переключение 5 пресетов.
- **Критерий приёмки:** Снег падает по всем мониторам (144 Гц + 60 Гц) с одинаковой скоростью, ложится на видимые окна, скрывается за перекрывающими окнами, не грузит CPU (< 2%).

### Milestone 4: Продвинутая физика и зимние эффекты
- **Задачи:**
  - Доработать `snow_grid.wgsl`: лавинное осыпание с краёв, сдувание ветром, таяние.
  - Реализовать перенос снега при перемещении окна, отряхивание при резкой тряске и осыпание при закрытии/сворачивании окна.
  - Добавить взаимодействие с курсором (вихрь на падающие частицы + смахивание сугробов).
  - Реализовать `icicles_frost.wgsl` (сосульки под окнами + иней по краям экрана), вьюгу/туман и time-of-day тинт.
- **Критерий приёмки:** Полный набор физических механик стабильно работает на всех пресетах; при закрытии/перетаскивании окон снег физически реагирует без артефактов.

### Milestone 5: Нативный UI на `iced` и Live IPC
- **Задачи:**
  - Реализовать `de-ui` с запуском по `--settings` (и управлением из трея / панели GNOME).
  - Настроить двусторонний IPC: live-передача изменений слайдеров/пресетов в демон, получение списка открытых окон для настройки исключений, телеметрии FPS и статуса GNOME-расширения.
  - Полировка сохранения конфига в TOML, hot-reload.
- **Критерий приёмки:** Изменение любого параметра в окне `iced` мгновенно меняет картинку снега без перезапуска; закрытие окна настроек завершает UI-процесс.

### Milestone 6: Подготовка Windows-бэкенда и релизная полировка
- **Задачи:**
  - Реализовать `crates/de-platform/src/windows/` (`windows-rs`: `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW`, прозрачность DX12/DComp, `EnumWindows` + `DWMWA_EXTENDED_FRAME_BOUNDS`, `GetCursorPos`, `GetSystemPowerStatus`, `tray-icon`).
  - Профилирование GPU/памяти, проверка отсутствия утечек при многократном подключении/отключении мониторов и смене пресетов.
  - Сборка release-бинарников, `.desktop` файл, автозапуск и системная установка `gnome_extension` в `/usr/share/gnome-shell/extensions/` при упаковке (`.deb`/`.rpm`/AUR).

---

## 10. Критические подводные камни (Guardrails для агента)

1. **Чёрный фон вместо прозрачности в `wgpu`:** на X11 без явного 32-bit ARGB visual swapchain будет непрозрачным; в `composite.wgsl` обязательно умножать RGB на Alpha (`vec4(rgb * a, a)`), если активен `CompositeAlphaMode::PreMultiplied`.
2. **Блокировка 144 Гц о 60 Гц:** никогда не крутить `PresentMode::Fifo` для двух мониторов последовательно в одном синхронном цикле.
3. **Утечка KWin-скриптов:** при старте выгружать старый `desktopeffects_bridge` (на случай краша), при выходе по `SIGINT`/`SIGTERM` гарантированно вызывать `unloadScript`.
4. **ESM-синтаксис GNOME Shell 45+:** использовать современный формат `export default class extends Extension` (`enable()` / `disable()`), а не устаревший `init()` из GNOME <= 44, и аккуратно очищать все сигналы/таймеры/D-Bus экспорты в `disable()`.
5. **Гонка автозапуска трея (`ksni`):** не паниковать при недоступности D-Bus `StatusNotifierWatcher` на старте сессии — использовать retry с backoff или fallback на индикатор GNOME-расширения.
