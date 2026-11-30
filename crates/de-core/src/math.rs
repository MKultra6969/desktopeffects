//! Deterministic math and coordinate conversion helpers shared across simulation and rendering.

use glam::Vec2;

/// Maximum allowed simulation time step in seconds (prevents physics spikes on stalls).
pub const MAX_SIMULATION_DT: f32 = 0.05;

/// Clamps frame delta time into `[0.0, 0.05]` seconds and guards against non-finite values.
pub fn clamp_dt(dt_secs: f32) -> f32 {
    if !dt_secs.is_finite() || dt_secs <= 0.0 {
        return 0.0;
    }
    dt_secs.min(MAX_SIMULATION_DT)
}

/// Converts a logical-pixel scalar into physical pixels using the monitor scale factor.
pub fn logical_to_physical(value: f32, scale_factor: f32) -> f32 {
    value * scale_factor.max(0.25)
}

/// Converts a physical-pixel scalar into logical pixels using the monitor scale factor.
pub fn physical_to_logical(value: f32, scale_factor: f32) -> f32 {
    value / scale_factor.max(0.25)
}

/// Converts a wind direction in degrees (0 = right, 90 = down, 180 = left) and strength into a 2D vector.
pub fn wind_vector(direction_deg: f32, strength: f32) -> Vec2 {
    let rad = direction_deg.to_radians();
    Vec2::new(rad.cos(), rad.sin()) * strength
}

/// Integer axis-aligned rectangle used for monitor/window intersection math.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RectI32 {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl RectI32 {
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(self) -> i64 {
        self.x as i64 + self.width as i64
    }

    pub fn bottom(self) -> i64 {
        self.y as i64 + self.height as i64
    }

    /// Computes the intersection rectangle between `self` and `other`, if non-empty.
    pub fn intersect(self, other: Self) -> Option<Self> {
        let left = self.x.max(other.x) as i64;
        let top = self.y.max(other.y) as i64;
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());

        if right <= left || bottom <= top {
            return None;
        }

        Some(Self {
            x: left as i32,
            y: top as i32,
            width: (right - left) as u32,
            height: (bottom - top) as u32,
        })
    }
}
