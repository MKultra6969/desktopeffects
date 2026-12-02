//! Number, percent and compass formatting helpers.

use de_core::types::Language;

pub(crate) fn format_thousands(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + 2);
    for (idx, ch) in s.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

pub(crate) fn percent(v: f32) -> String {
    format!("{:.0}%", v * 100.0)
}

pub(crate) fn wind_compass(deg: f32, lang: Language) -> &'static str {
    let d = deg.rem_euclid(360.0);
    if !(22.5..337.5).contains(&d) {
        lang.t("right", "вправо")
    } else if d < 67.5 {
        lang.t("down-right", "вправо-вниз")
    } else if d < 112.5 {
        lang.t("down", "вниз")
    } else if d < 157.5 {
        lang.t("down-left", "влево-вниз")
    } else if d < 202.5 {
        lang.t("left", "влево")
    } else if d < 247.5 {
        lang.t("up-left", "влево-вверх")
    } else if d < 292.5 {
        lang.t("up", "вверх")
    } else {
        lang.t("up-right", "вправо-вверх")
    }
}
