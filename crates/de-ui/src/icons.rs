//! Embedded Lucide icons and the tinted `svg` helper.

use iced::widget::svg;
use iced::{Color, Element};

use crate::state::Message;

// ---------- Icons (Lucide, ISC — see assets/icons/LICENSE) ----------

pub const OVERVIEW: &[u8] = include_bytes!("../../../assets/icons/sliders-horizontal.svg");
pub const SNOW: &[u8] = include_bytes!("../../../assets/icons/snowflake.svg");
pub const CURSOR: &[u8] = include_bytes!("../../../assets/icons/mouse-pointer-2.svg");
pub const RAIN: &[u8] = include_bytes!("../../../assets/icons/cloud-rain.svg");
pub const ATMOSPHERE: &[u8] = include_bytes!("../../../assets/icons/cloud-fog.svg");
pub const PERFORMANCE: &[u8] = include_bytes!("../../../assets/icons/gauge.svg");
pub const PAUSE: &[u8] = include_bytes!("../../../assets/icons/pause.svg");
pub const PLAY: &[u8] = include_bytes!("../../../assets/icons/play.svg");
pub const WIND: &[u8] = include_bytes!("../../../assets/icons/wind.svg");
pub const RESET: &[u8] = include_bytes!("../../../assets/icons/rotate-ccw.svg");
pub const CLOSE: &[u8] = include_bytes!("../../../assets/icons/x.svg");
pub const CHECK: &[u8] = include_bytes!("../../../assets/icons/check.svg");

pub(crate) fn icon<'a>(bytes: &'static [u8], color: Color) -> Element<'a, Message> {
    svg(svg::Handle::from_memory(bytes))
        .width(16)
        .height(16)
        .style(move |_, _| svg::Style { color: Some(color) })
        .into()
}
