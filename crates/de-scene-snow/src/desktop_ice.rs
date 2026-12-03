//! Ice sheet over the desktop wallpaper with cursor-scratch clearing.
//!
//! The simulation stores one `0..=1` scratch value per coarse grid cell
//! (0 = intact ice, 1 = wiped clean). The render shader draws procedural frost
//! over wallpaper-only mask cells and subtracts this map. Scratches slowly
//! refreeze, so the desktop recovers when left alone.

use de_core::types::MonitorInfo;

const CELL_LOGICAL: f32 = 7.0;
const MAX_GRID_W: usize = 512;
const MAX_GRID_H: usize = 320;
const REFREEZE_RATE: f32 = 0.06;
const BRUSH_RADIUS: f32 = 30.0;

/// Cursor sample in logical monitor-local pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DesktopIceCursor {
    pub pos: [f32; 2],
    pub prev: Option<[f32; 2]>,
    /// Logical pixels per second; slow hover barely marks the ice.
    pub speed: f32,
    /// Left button held (where the backend reports it); hover speed scratches on
    /// compositors that do not forward button state.
    pub left_down: bool,
    pub valid: bool,
}

/// Per-monitor scratch grid for the wallpaper ice sheet.
pub struct DesktopIceSim {
    grid_w: usize,
    grid_h: usize,
    logical_w: f32,
    logical_h: f32,
    scratch: Vec<f32>,
    bytes: Vec<u8>,
    dirty: bool,
    has_scratch: bool,
    ready: bool,
}

impl Default for DesktopIceSim {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopIceSim {
    pub fn new() -> Self {
        Self {
            grid_w: 0,
            grid_h: 0,
            logical_w: 0.0,
            logical_h: 0.0,
            scratch: Vec::new(),
            bytes: Vec::new(),
            dirty: true,
            has_scratch: false,
            ready: false,
        }
    }

    /// Rebuilds the grid when the monitor's logical size changes.
    pub fn ensure_size(&mut self, monitor: &MonitorInfo) {
        let logical_w = monitor.logical_width().max(2.0);
        let logical_h = monitor.logical_height().max(2.0);
        let mut cell = CELL_LOGICAL;
        if logical_w / cell > MAX_GRID_W as f32 {
            cell = logical_w / MAX_GRID_W as f32;
        }
        if logical_h / cell > MAX_GRID_H as f32 {
            cell = logical_h / MAX_GRID_H as f32;
        }
        let grid_w = (logical_w / cell).ceil().max(1.0) as usize;
        let grid_h = (logical_h / cell).ceil().max(1.0) as usize;

        if self.ready
            && self.grid_w == grid_w
            && self.grid_h == grid_h
            && (self.logical_w - logical_w).abs() < 0.5
            && (self.logical_h - logical_h).abs() < 0.5
        {
            return;
        }

        self.grid_w = grid_w;
        self.grid_h = grid_h;
        self.logical_w = logical_w;
        self.logical_h = logical_h;
        self.scratch.resize(grid_w * grid_h, 0.0);
        self.scratch.fill(0.0);
        self.bytes.resize(grid_w * grid_h, 0);
        self.bytes.fill(0);
        self.has_scratch = false;
        self.ready = true;
        self.dirty = true;
    }

    /// Advances refreezing and stamps cursor strokes. Returns true when a new
    /// scratch mark was added this frame.
    pub fn step(
        &mut self,
        monitor: &MonitorInfo,
        dt: f32,
        enabled: bool,
        cursor: Option<DesktopIceCursor>,
    ) -> bool {
        self.ensure_size(monitor);
        if !self.ready {
            return false;
        }
        if !enabled {
            self.clear();
            return false;
        }

        let dt = if dt.is_finite() {
            dt.clamp(0.0, 0.1)
        } else {
            0.0
        };
        let mut changed = false;

        if self.has_scratch {
            let decay = (-REFREEZE_RATE * dt).exp();
            for value in &mut self.scratch {
                if *value > 0.0 {
                    *value *= decay;
                    if *value < 0.004 {
                        *value = 0.0;
                    }
                }
            }
            self.has_scratch = self.scratch.iter().any(|v| *v > 0.0);
            changed = true;
        }

        let mut touched = false;
        if let Some(c) = cursor.filter(|c| c.valid) {
            let strength = if c.left_down {
                1.0
            } else {
                (c.speed / 420.0).clamp(0.0, 0.75)
            };
            if strength > 0.01 {
                let mut prev = c.prev.unwrap_or(c.pos);
                let jump = ((c.pos[0] - prev[0]).powi(2) + (c.pos[1] - prev[1]).powi(2)).sqrt();
                if jump > 260.0 {
                    prev = c.pos;
                }
                let brush = BRUSH_RADIUS * (0.75 + 0.25 * strength);
                let brush_sq = (brush * brush).max(1.0);
                let cell_w = (self.logical_w / self.grid_w as f32).max(0.5);
                let cell_h = (self.logical_h / self.grid_h as f32).max(0.5);

                let min_x = prev[0].min(c.pos[0]) - brush;
                let max_x = prev[0].max(c.pos[0]) + brush;
                let min_y = prev[1].min(c.pos[1]) - brush;
                let max_y = prev[1].max(c.pos[1]) + brush;
                let gx0 = ((min_x / cell_w).floor() as i32).clamp(0, self.grid_w as i32 - 1);
                let gx1 = ((max_x / cell_w).ceil() as i32).clamp(0, self.grid_w as i32 - 1);
                let gy0 = ((min_y / cell_h).floor() as i32).clamp(0, self.grid_h as i32 - 1);
                let gy1 = ((max_y / cell_h).ceil() as i32).clamp(0, self.grid_h as i32 - 1);

                for gy in gy0..=gy1 {
                    let wy = (gy as f32 + 0.5) * cell_h;
                    let row = gy as usize * self.grid_w;
                    for gx in gx0..=gx1 {
                        let wx = (gx as f32 + 0.5) * cell_w;
                        let dist_sq =
                            point_segment_dist_sq(wx, wy, prev[0], prev[1], c.pos[0], c.pos[1]);
                        if dist_sq >= brush_sq {
                            continue;
                        }
                        let q = 1.0 - (dist_sq / brush_sq).sqrt();
                        let target = strength * (0.35 + 0.65 * q);
                        let idx = row + gx as usize;
                        if target > self.scratch[idx] {
                            self.scratch[idx] = target;
                            touched = true;
                        }
                    }
                }
                if touched {
                    self.has_scratch = true;
                    changed = true;
                }
            }
        }

        if changed {
            self.pack_bytes();
            self.dirty = true;
        }
        touched
    }

    /// Clears all scratches and requests one zeroed upload.
    pub fn clear(&mut self) {
        if self.has_scratch {
            self.scratch.fill(0.0);
            self.bytes.fill(0);
            self.has_scratch = false;
            self.dirty = true;
        }
    }

    pub fn is_ready(&self) -> bool {
        self.ready
    }

    pub fn grid_size(&self) -> (u32, u32) {
        (self.grid_w as u32, self.grid_h as u32)
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Returns and clears the pending-upload flag.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// Forces the next frame to upload the scratch texture again (GPU resources were rebuilt).
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    fn pack_bytes(&mut self) {
        for (dst, &src) in self.bytes.iter_mut().zip(&self.scratch) {
            *dst = (src.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
}

fn point_segment_dist_sq(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = (bax * bax + bay * bay).max(1e-6);
    let t = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
    let dx = pax - bax * t;
    let dy = pay - bay * t;
    dx * dx + dy * dy
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor() -> MonitorInfo {
        MonitorInfo {
            id: 1,
            name: "TEST".into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
            refresh_hz: 60.0,
        }
    }

    #[test]
    fn grid_covers_monitor_and_respects_cap() {
        let m = monitor();
        let mut sim = DesktopIceSim::new();
        sim.ensure_size(&m);
        let (w, h) = sim.grid_size();
        assert!(w > 100 && h > 50, "grid should be reasonably fine");
        assert!(w <= MAX_GRID_W as u32 && h <= MAX_GRID_H as u32);
        assert_eq!(sim.bytes().len(), (w * h) as usize);
    }

    #[test]
    fn cursor_scratches_and_refreezes() {
        let m = monitor();
        let mut sim = DesktopIceSim::new();
        sim.ensure_size(&m);
        let _ = sim.take_dirty();

        let cursor = DesktopIceCursor {
            pos: [400.0, 300.0],
            prev: Some([300.0, 300.0]),
            speed: 900.0,
            left_down: true,
            valid: true,
        };
        assert!(sim.step(&m, 1.0 / 60.0, true, Some(cursor)));
        assert!(sim.bytes().iter().any(|&b| b > 0));
        assert!(sim.take_dirty());

        // Left alone, the scratches refreeze and the upload flag eventually stops.
        for _ in 0..10_000 {
            sim.step(&m, 1.0 / 60.0, true, None);
        }
        assert!(!sim.has_scratch);
        assert!(sim.bytes().iter().all(|&b| b == 0));
    }

    #[test]
    fn disabling_clears_scratch() {
        let m = monitor();
        let mut sim = DesktopIceSim::new();
        sim.ensure_size(&m);
        let cursor = DesktopIceCursor {
            pos: [100.0, 100.0],
            prev: None,
            speed: 0.0,
            left_down: true,
            valid: true,
        };
        let _ = sim.step(&m, 1.0 / 60.0, true, Some(cursor));
        assert!(sim.has_scratch);
        sim.step(&m, 1.0 / 60.0, false, None);
        assert!(!sim.has_scratch);
        assert!(sim.bytes().iter().all(|&b| b == 0));
    }
}
