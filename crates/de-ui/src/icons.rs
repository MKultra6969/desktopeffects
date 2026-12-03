//! Embedded Lucide icons and the tinted `svg` helper.

use std::sync::LazyLock;

use iced::widget::svg;
use iced::{Color, Element};

use crate::state::Message;

// ---------- Icons (Lucide, ISC — see assets/icons/LICENSE) ----------

#[derive(Debug, Clone, Copy)]
pub(crate) enum Icon {
    Overview,
    Snow,
    Cursor,
    Rain,
    Atmosphere,
    Performance,
    Pause,
    Play,
    Wind,
    Reset,
    Close,
    Check,
    Effects,
}

/// One handle per icon, built once; indexed by `Icon as usize`.
static HANDLES: LazyLock<[svg::Handle; 13]> = LazyLock::new(|| {
    [
        svg::Handle::from_memory(
            include_bytes!("../../../assets/icons/sliders-horizontal.svg").as_slice(),
        ),
        svg::Handle::from_memory(include_bytes!("../../../assets/icons/snowflake.svg").as_slice()),
        svg::Handle::from_memory(
            include_bytes!("../../../assets/icons/mouse-pointer-2.svg").as_slice(),
        ),
        svg::Handle::from_memory(include_bytes!("../../../assets/icons/cloud-rain.svg").as_slice()),
        svg::Handle::from_memory(include_bytes!("../../../assets/icons/cloud-fog.svg").as_slice()),
        svg::Handle::from_memory(include_bytes!("../../../assets/icons/gauge.svg").as_slice()),
        svg::Handle::from_memory(include_bytes!("../../../assets/icons/pause.svg").as_slice()),
        svg::Handle::from_memory(include_bytes!("../../../assets/icons/play.svg").as_slice()),
        svg::Handle::from_memory(include_bytes!("../../../assets/icons/wind.svg").as_slice()),
        svg::Handle::from_memory(include_bytes!("../../../assets/icons/rotate-ccw.svg").as_slice()),
        svg::Handle::from_memory(include_bytes!("../../../assets/icons/x.svg").as_slice()),
        svg::Handle::from_memory(include_bytes!("../../../assets/icons/check.svg").as_slice()),
        svg::Handle::from_memory(include_bytes!("../../../assets/icons/sparkles.svg").as_slice()),
    ]
});

/// `color.a` drives `Svg::opacity`, the only fade tiny-skia honours; the tint keeps alpha 1
/// so the raster cache key stays stable while the fade runs.
pub(crate) fn icon<'a>(which: Icon, color: Color) -> Element<'a, Message> {
    svg(HANDLES[which as usize].clone())
        .width(16)
        .height(16)
        .opacity(color.a)
        .style(move |_, _| svg::Style {
            color: Some(Color { a: 1.0, ..color }),
        })
        .into()
}
