//! Shared Wayland client helpers used by both KDE (`wlr-layer-shell`) and GNOME (`xdg_shell`) backends.

use std::ffi::c_void;
use std::ptr::NonNull;

use de_core::types::MonitorInfo;
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
};
use smithay_client_toolkit::compositor::{CompositorState, Region};
use smithay_client_toolkit::output::OutputInfo;
use wayland_client::protocol::wl_surface;
use wayland_client::{Connection, EventQueue, Proxy};

use crate::PlatformError;

/// Converts an SCTK `OutputInfo` into `de_core::types::MonitorInfo`.
pub fn monitor_info_from_output(info: &OutputInfo, fallback_index: usize) -> MonitorInfo {
    let (x, y) = info.logical_position.unwrap_or(info.location);

    let current_mode = info
        .modes
        .iter()
        .find(|m| m.current)
        .or_else(|| info.modes.first());

    let (phys_w, phys_h, refresh_hz) = if let Some(mode) = current_mode {
        let hz = if mode.refresh_rate > 0 {
            mode.refresh_rate as f32 / 1000.0
        } else {
            60.0
        };
        (
            mode.dimensions.0.max(1) as u32,
            mode.dimensions.1.max(1) as u32,
            hz,
        )
    } else if let Some((lw, lh)) = info.logical_size {
        let scale = info.scale_factor.max(1);
        (
            (lw.max(1) * scale) as u32,
            (lh.max(1) * scale) as u32,
            60.0,
        )
    } else {
        (1920, 1080, 60.0)
    };

    let name = info
        .name
        .clone()
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| format!("WL-{fallback_index}"));

    MonitorInfo {
        id: u64::from(info.id),
        name,
        x,
        y,
        width: phys_w,
        height: phys_h,
        scale_factor: (info.scale_factor.max(1)) as f32,
        refresh_hz,
    }
}

/// Extracts C `wl_display*` and `wl_surface*` raw handles for `wgpu` Vulkan surface creation.
pub fn wayland_surface_handles(
    conn: &Connection,
    surface: &wl_surface::WlSurface,
) -> Result<(RawDisplayHandle, RawWindowHandle), PlatformError> {
    let display_ptr = conn.backend().display_ptr() as *mut c_void;
    let display_nn = NonNull::new(display_ptr).ok_or_else(|| {
        PlatformError::InitFailed(
            "Wayland backend returned null wl_display pointer (expected system/dlopen backend)"
                .into(),
        )
    })?;

    let surface_ptr = surface.id().as_ptr() as *mut c_void;
    let surface_nn = NonNull::new(surface_ptr).ok_or_else(|| {
        PlatformError::InitFailed("WlSurface returned null wl_proxy pointer".into())
    })?;

    Ok((
        RawDisplayHandle::Wayland(WaylandDisplayHandle::new(display_nn)),
        RawWindowHandle::Wayland(WaylandWindowHandle::new(surface_nn)),
    ))
}

/// Attaches an empty `wl_region` as the input region so pointer events pass through completely.
pub fn attach_empty_input_region(
    compositor: &CompositorState,
    surface: &wl_surface::WlSurface,
) -> Result<(), PlatformError> {
    let empty_region = Region::new(compositor)
        .map_err(|e| PlatformError::InitFailed(format!("wl_region creation failed: {e}")))?;
    surface.set_input_region(Some(empty_region.wl_region()));
    Ok(())
}

/// Flushes outgoing requests and dispatches any immediately available Wayland events without blocking.
pub fn pump_wayland_queue<S>(
    conn: &Connection,
    queue: &mut EventQueue<S>,
    state: &mut S,
) -> Result<(), PlatformError> {
    conn.flush()
        .map_err(|e| PlatformError::InitFailed(format!("Wayland flush failed: {e}")))?;
    queue
        .dispatch_pending(state)
        .map_err(|e| PlatformError::InitFailed(format!("Wayland dispatch_pending failed: {e}")))?;

    if let Some(guard) = queue.prepare_read() {
        let _ = guard.read();
        queue
            .dispatch_pending(state)
            .map_err(|e| PlatformError::InitFailed(format!("Wayland dispatch failed: {e}")))?;
    }
    Ok(())
}
