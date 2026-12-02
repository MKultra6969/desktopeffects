//! Number, percent and compass formatting helpers.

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

pub(crate) fn wind_compass(deg: f32) -> &'static str {
    let d = deg.rem_euclid(360.0);
    if !(22.5..337.5).contains(&d) {
        "вправо"
    } else if d < 67.5 {
        "вправо-вниз"
    } else if d < 112.5 {
        "вниз"
    } else if d < 157.5 {
        "влево-вниз"
    } else if d < 202.5 {
        "влево"
    } else if d < 247.5 {
        "влево-вверх"
    } else if d < 292.5 {
        "вверх"
    } else {
        "вправо-вверх"
    }
}
