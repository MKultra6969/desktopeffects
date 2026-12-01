# 001. de-ui остается на tiny-skia

- Статус: Принято
- Дата: 2026-12-01

## Контекст

- `Cargo.toml:23`: iced 0.14 с фичами `tiny-skia`, `x11`, `wayland`, `tokio`, `crisp`, `linux-theme-detection`, `svg`. Фича `wgpu` не включена.
- `Cargo.toml:40`: проект закрепляет `wgpu = "30"`, его использует `crates/de-render`.
- `iced_wgpu-0.14.0/Cargo.toml:110-111`: iced_wgpu зависит от `wgpu 27.0`. В `Cargo.lock` уже есть обе мажорные версии: `wgpu 27.0.1` (строка 4020) и `wgpu 30.0.2` (строка 4043). Включение backend wgpu в iced дает две мажорные версии wgpu без общего device.
- `iced_renderer-0.14.0/src/fallback.rs:278`: backend выбирается переменной окружения `ICED_BACKEND`.
- `iced_renderer-0.14.0/src/fallback.rs:443-458`: на tiny-skia виджет `shader` не рисует, а пишет предупреждение (строка 454).
- `iced_tiny_skia-0.14.1/src/window/compositor.rs:218-219`: кадр выводится сразу (`buffer.present()`), vsync нет.
- `iced_tiny_skia-0.14.1/src/vector.rs:38` и `:51-58`: прозрачность SVG передается через `opacity` в `PixmapPaint`. `vector.rs:185`: цветовой фильтр SVG игнорирует альфу. Поэтому fade делается через `Svg::opacity`.
- Тени: размытая `Shadow` контейнера при частичной перерисовке ложится поверх содержимого. В `crates/de-ui` используется `soft_shadow`, ступенчатая тень из вложенных контейнеров.
- Wayland/GNOME: `winit-0.30.13/src/platform_impl/linux/wayland/window/state.rs:990-996` запрашивает серверные декорации (SSD). `state.rs:277-306` создает клиентский frame (CSD), если компоновщик выбрал `DecorationMode::Client`. GNOME Shell SSD не предлагает (внешний факт, в коде не проверялся), поэтому winit рисует свою полосу заголовка. Это конфликтует с `DESIGN.md:89` («Нативные декорации ОС (SSD) сохраняются»).

## Решение

- Оставляем tiny-skia. Анимации делаем дешевыми: fade через `Svg::opacity`, без блюра теней.
- Тень остается ступенчатой (`soft_shadow`), а не `Shadow` с размытием.
- Будущее превью-полоску строим на `canvas`, а не на `shader`.
- CSD winit на GNOME Wayland принимаем как есть. Отдельная задача: проверить libdecor или CSD в стиле Adwaita и согласовать с `DESIGN.md` §2.

## Последствия

- Плюс: один стек wgpu (30), нет второй мажорной версии, UI не зависит от GPU-драйвера.
- Минус: нет vsync, при частых перерисовках выше нагрузка на CPU; GPU-шейдеры в UI недоступны.
- Пересмотреть, когда: выйдет релиз iced с wgpu 30 или новее (тогда возможен общий device); GPU-превью станет требованием; либо пользователи GNOME массово жалуются на CSD-заголовок.
