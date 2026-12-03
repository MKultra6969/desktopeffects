//! Linux X11 transparent click-through overlay, stacking-order window tracker,
//! XInput2 cursor tracker, system tray, and UPower battery monitoring.

use std::collections::{HashMap, HashSet};
use std::num::{NonZeroI32, NonZeroU32};
use std::ptr::NonNull;
use std::time::Instant;

use de_core::config::SceneConfig;
use de_core::policy::{is_own_overlay_class, update_cursor_velocity};
use de_core::presets::PresetKind;
use de_core::types::{CursorState, Language, MonitorInfo, SessionBackend, WindowRect};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle, XcbDisplayHandle, XcbWindowHandle};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::randr;
use x11rb::protocol::shape;
use x11rb::protocol::xfixes;
use x11rb::protocol::xinput;
use x11rb::protocol::xproto::{
    self, AtomEnum, ChangeWindowAttributesAux, ColormapAlloc, ConnectionExt as _, CreateWindowAux,
    EventMask, KeyButMask, MapState, PropMode, VisualClass, WindowClass,
};
use x11rb::wrapper::ConnectionExt as _;
use x11rb::xcb_ffi::XCBConnection;

use super::backdrop_capture::{LinuxBackdropCapture, LinuxCaptureCapability};
use super::services::LinuxServices;
use crate::{OverlayBackend, OverlayEvent, OverlayTarget, PlatformError};

struct X11Atoms {
    net_client_list_stacking: u32,
    net_active_window: u32,
    net_wm_state: u32,
    net_wm_state_hidden: u32,
    net_wm_state_fullscreen: u32,
    net_wm_window_type: u32,
    net_wm_window_type_desktop: u32,
    net_wm_window_type_dock: u32,
    net_frame_extents: u32,
}

impl X11Atoms {
    fn intern_all(conn: &XCBConnection) -> Result<Self, PlatformError> {
        Ok(Self {
            net_client_list_stacking: intern_atom(conn, b"_NET_CLIENT_LIST_STACKING")?,
            net_active_window: intern_atom(conn, b"_NET_ACTIVE_WINDOW")?,
            net_wm_state: intern_atom(conn, b"_NET_WM_STATE")?,
            net_wm_state_hidden: intern_atom(conn, b"_NET_WM_STATE_HIDDEN")?,
            net_wm_state_fullscreen: intern_atom(conn, b"_NET_WM_STATE_FULLSCREEN")?,
            net_wm_window_type: intern_atom(conn, b"_NET_WM_WINDOW_TYPE")?,
            net_wm_window_type_desktop: intern_atom(conn, b"_NET_WM_WINDOW_TYPE_DESKTOP")?,
            net_wm_window_type_dock: intern_atom(conn, b"_NET_WM_WINDOW_TYPE_DOCK")?,
            net_frame_extents: intern_atom(conn, b"_NET_FRAME_EXTENTS")?,
        })
    }
}

struct X11OverlayWindow {
    monitor: MonitorInfo,
    window_id: u32,
    colormap_id: u32,
    visual_id: u32,
}

/// X11 overlay + window/cursor tracker backend.
pub struct X11OverlayBackend {
    conn: XCBConnection,
    screen_num: usize,
    root: u32,
    argb_visual: u32,
    atoms: X11Atoms,
    windows: HashMap<u64, X11OverlayWindow>,
    pending_destroy: HashMap<u64, X11OverlayWindow>,
    tracked_clients: HashSet<u32>,
    prev_cursor: CursorState,
    last_cursor_time: Instant,
    xinput2_enabled: bool,
    prev_secondary: bool,
    shift_keys: u8,
    services: LinuxServices,
    backdrop_capture: LinuxBackdropCapture,
}

impl X11OverlayBackend {
    /// Connects to the X11 display, opens ARGB32 overlay windows, and subscribes to
    /// `_NET_CLIENT_LIST_STACKING` and XInput2 `XI_RawMotion`.
    pub fn connect(initial_preset: PresetKind, language: Language) -> Result<Self, PlatformError> {
        x11rb::xcb_ffi::load_libxcb().map_err(|e| {
            PlatformError::InitFailed(format!("failed to load libxcb.so.1 at runtime: {e}"))
        })?;

        let (conn, screen_num) = XCBConnection::connect(None)
            .map_err(|e| PlatformError::InitFailed(format!("X11 connect failed: {e}")))?;

        let screen = conn
            .setup()
            .roots
            .get(screen_num)
            .ok_or_else(|| PlatformError::InitFailed("missing X11 screen".into()))?;
        let root = screen.root;

        let argb_visual = find_argb32_visual(screen).ok_or_else(|| {
            PlatformError::InitFailed("no 32-bit TrueColor ARGB visual found on X11 screen".into())
        })?;

        xfixes::query_version(&conn, 4, 0)
            .map_err(|e| PlatformError::InitFailed(format!("XFixes query failed: {e}")))?
            .reply()
            .map_err(|e| PlatformError::InitFailed(format!("XFixes reply failed: {e}")))?;

        let atoms = X11Atoms::intern_all(&conn)?;

        // Subscribe to root PropertyChange (_NET_CLIENT_LIST_STACKING, _NET_ACTIVE_WINDOW).
        let _ = conn.change_window_attributes(
            root,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        );

        // Enable XInput2 XI_RawMotion on root window for zero-focus cursor tracking.
        let xinput2_enabled = match xinput::xi_query_version(&conn, 2, 1)
            .ok()
            .and_then(|c| c.reply().ok())
        {
            Some(_) => {
                let masks = [xinput::EventMask {
                    deviceid: 1, // XIAllMasterDevices
                    mask: vec![
                        xinput::XIEventMask::RAW_MOTION
                            | xinput::XIEventMask::RAW_BUTTON_PRESS
                            | xinput::XIEventMask::RAW_BUTTON_RELEASE
                            | xinput::XIEventMask::RAW_KEY_PRESS
                            | xinput::XIEventMask::RAW_KEY_RELEASE,
                    ],
                }];
                xinput::xi_select_events(&conn, root, &masks)
                    .ok()
                    .is_some_and(|cookie| cookie.check().is_ok())
            }
            None => false,
        };

        let monitors = query_x11_monitors(&conn, root, screen)?;
        tracing::info!(
            count = monitors.len(),
            visual = format_args!("0x{argb_visual:x}"),
            xinput2_enabled,
            "Discovered X11 monitors with ARGB32 visual"
        );

        let services = LinuxServices::start(initial_preset, language)?;
        let backdrop_capture = LinuxBackdropCapture::new(
            LinuxCaptureCapability::X11,
            Some(services.runtime().clone()),
        );

        let mut backend = Self {
            conn,
            screen_num,
            root,
            argb_visual,
            atoms,
            windows: HashMap::new(),
            pending_destroy: HashMap::new(),
            tracked_clients: HashSet::new(),
            prev_cursor: CursorState::default(),
            last_cursor_time: Instant::now(),
            xinput2_enabled,
            prev_secondary: false,
            shift_keys: 0,
            services,
            backdrop_capture,
        };

        for monitor in monitors {
            let win = backend.create_overlay_window(monitor)?;
            backend.windows.insert(win.monitor.id, win);
        }

        backend
            .conn
            .flush()
            .map_err(|e| PlatformError::InitFailed(format!("X11 flush failed: {e}")))?;

        Ok(backend)
    }

    fn create_overlay_window(
        &self,
        monitor: MonitorInfo,
    ) -> Result<X11OverlayWindow, PlatformError> {
        let colormap_id = self
            .conn
            .generate_id()
            .map_err(|e| PlatformError::InitFailed(format!("generate colormap id: {e}")))?;
        self.conn
            .create_colormap(
                ColormapAlloc::NONE,
                colormap_id,
                self.root,
                self.argb_visual,
            )
            .map_err(|e| PlatformError::InitFailed(format!("create_colormap: {e}")))?;

        let window_id = self
            .conn
            .generate_id()
            .map_err(|e| PlatformError::InitFailed(format!("generate window id: {e}")))?;

        let aux = CreateWindowAux::new()
            .background_pixel(0)
            .border_pixel(0)
            .override_redirect(1)
            .colormap(colormap_id)
            .event_mask(EventMask::EXPOSURE | EventMask::STRUCTURE_NOTIFY);

        self.conn
            .create_window(
                32,
                window_id,
                self.root,
                monitor.x as i16,
                monitor.y as i16,
                monitor.width.max(1) as u16,
                monitor.height.max(1) as u16,
                0,
                WindowClass::INPUT_OUTPUT,
                self.argb_visual,
                &aux,
            )
            .map_err(|e| PlatformError::InitFailed(format!("create_window ARGB32: {e}")))?;

        set_ewmh_overlay_atoms(&self.conn, window_id)?;

        // Empty XFixes input region => 100% click-through.
        let region_id = self
            .conn
            .generate_id()
            .map_err(|e| PlatformError::InitFailed(format!("generate region id: {e}")))?;
        xfixes::create_region(&self.conn, region_id, &[])
            .map_err(|e| PlatformError::InitFailed(format!("xfixes create_region: {e}")))?;
        xfixes::set_window_shape_region(&self.conn, window_id, shape::SK::INPUT, 0, 0, region_id)
            .map_err(|e| PlatformError::InitFailed(format!("xfixes set_window_shape_region: {e}")))?;
        xfixes::destroy_region(&self.conn, region_id)
            .map_err(|e| PlatformError::InitFailed(format!("xfixes destroy_region: {e}")))?;

        self.conn
            .map_window(window_id)
            .map_err(|e| PlatformError::InitFailed(format!("map_window: {e}")))?;

        Ok(X11OverlayWindow {
            monitor,
            window_id,
            colormap_id,
            visual_id: self.argb_visual,
        })
    }

    fn display_handle(&self) -> RawDisplayHandle {
        let raw_conn = self.conn.get_raw_xcb_connection();
        let handle = XcbDisplayHandle::new(NonNull::new(raw_conn), self.screen_num as i32);
        RawDisplayHandle::Xcb(handle)
    }

    fn make_target(&self, win: &X11OverlayWindow) -> OverlayTarget {
        let mut wh = XcbWindowHandle::new(
            NonZeroU32::new(win.window_id).expect("X11 window ID is always non-zero"),
        );
        wh.visual_id = NonZeroU32::new(win.visual_id);
        OverlayTarget {
            monitor: win.monitor.clone(),
            display_handle: self.display_handle(),
            window_handle: RawWindowHandle::Xcb(wh),
        }
    }

    fn is_own_window(&self, xid: u32) -> bool {
        self.windows.values().any(|w| w.window_id == xid)
            || self.pending_destroy.values().any(|w| w.window_id == xid)
    }

    fn query_stacking_windows(&mut self) -> Vec<WindowRect> {
        let Ok(prop_cookie) = self.conn.get_property(
            false,
            self.root,
            self.atoms.net_client_list_stacking,
            AtomEnum::WINDOW,
            0,
            1024,
        ) else {
            return Vec::new();
        };
        let Ok(prop) = prop_cookie.reply() else {
            return Vec::new();
        };

        let xids: Vec<u32> = prop
            .value32()
            .map(|iter| iter.collect())
            .unwrap_or_default();

        let mut windows = Vec::with_capacity(xids.len());
        let mut next_tracked = HashSet::with_capacity(xids.len());

        for (z_idx, xid) in xids.into_iter().enumerate() {
            if self.is_own_window(xid) {
                continue;
            }
            next_tracked.insert(xid);

            if !self.tracked_clients.contains(&xid) {
                let _ = self.conn.change_window_attributes(
                    xid,
                    &ChangeWindowAttributesAux::new()
                        .event_mask(EventMask::STRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE),
                );
            }

            if let Some(rect) = self.inspect_client_window(xid, z_idx as u32) {
                windows.push(rect);
            }
        }

        self.tracked_clients = next_tracked;
        windows
    }

    fn inspect_client_window(&self, xid: u32, z_order: u32) -> Option<WindowRect> {
        let attrs = self.conn.get_window_attributes(xid).ok()?.reply().ok()?;
        let geom = self.conn.get_geometry(xid).ok()?.reply().ok()?;
        let coords = self
            .conn
            .translate_coordinates(xid, self.root, 0, 0)
            .ok()?
            .reply()
            .ok()?;

        let mut x = i32::from(coords.dst_x);
        let mut y = i32::from(coords.dst_y);
        let mut width = u32::from(geom.width);
        let mut height = u32::from(geom.height);

        // Expand client bounds with `_NET_FRAME_EXTENTS` (titlebar/border) when reparented by WM.
        if let Ok(ext_cookie) = self.conn.get_property(
            false,
            xid,
            self.atoms.net_frame_extents,
            AtomEnum::CARDINAL,
            0,
            4,
        ) && let Ok(ext_reply) = ext_cookie.reply()
            && let Some(ext) = ext_reply.value32()
        {
            let vals: Vec<u32> = ext.collect();
            if vals.len() == 4 {
                let (left, right, top, bottom) = (vals[0], vals[1], vals[2], vals[3]);
                x -= left as i32;
                y -= top as i32;
                width = width.saturating_add(left + right);
                height = height.saturating_add(top + bottom);
            }
        }

        let state_atoms: Vec<u32> = self
            .conn
            .get_property(false, xid, self.atoms.net_wm_state, AtomEnum::ATOM, 0, 32)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(|it| it.collect()))
            .unwrap_or_default();

        let is_minimized = attrs.map_state != MapState::VIEWABLE
            || state_atoms.contains(&self.atoms.net_wm_state_hidden);
        let is_fullscreen = state_atoms.contains(&self.atoms.net_wm_state_fullscreen);

        let type_atoms: Vec<u32> = self
            .conn
            .get_property(
                false,
                xid,
                self.atoms.net_wm_window_type,
                AtomEnum::ATOM,
                0,
                16,
            )
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(|it| it.collect()))
            .unwrap_or_default();

        let is_desktop_or_panel = type_atoms.contains(&self.atoms.net_wm_window_type_desktop)
            || type_atoms.contains(&self.atoms.net_wm_window_type_dock);

        let app_class = read_wm_class(&self.conn, xid);

        Some(WindowRect {
            id: u64::from(xid),
            x,
            y,
            width,
            height,
            z_order,
            is_minimized,
            is_fullscreen,
            is_desktop_or_panel,
            app_class,
            ..Default::default()
        })
    }

    fn query_cursor_state(&mut self) -> Option<(CursorState, KeyButMask)> {
        let reply = self.conn.query_pointer(self.root).ok()?.reply().ok()?;
        let now = Instant::now();
        let dt = now.duration_since(self.last_cursor_time).as_secs_f32();
        self.last_cursor_time = now;

        let mut next = update_cursor_velocity(
            self.prev_cursor,
            f32::from(reply.root_x),
            f32::from(reply.root_y),
            dt,
        );
        if !self.xinput2_enabled {
            next.left_down = reply.mask.contains(KeyButMask::BUTTON1);
        }
        self.prev_cursor = next;
        Some((next, reply.mask))
    }

    fn update_snowball_input(
        &mut self,
        secondary: bool,
        shift_keys: u8,
        events: &mut Vec<OverlayEvent>,
    ) {
        let was_down = self.prev_secondary || self.shift_keys != 0;
        let down = secondary || shift_keys != 0;
        self.prev_secondary = secondary;
        self.shift_keys = shift_keys;
        if down != was_down {
            events.push(if down {
                OverlayEvent::PickupSnowball
            } else {
                OverlayEvent::ReleaseSnowball
            });
        }
    }

    /// True when the pointer sits over this daemon's own settings window, where
    /// overlay clicks (fireworks, icicle snaps) must not fire.
    fn pointer_over_settings(&mut self, x: f32, y: f32) -> bool {
        self.query_stacking_windows().iter().any(|w| {
            !w.is_minimized
                && is_own_overlay_class(&w.app_class)
                && x >= w.x as f32
                && y >= w.y as f32
                && x < w.x as f32 + w.width as f32
                && y < w.y as f32 + w.height as f32
        })
    }

    fn update_shift_key(&mut self, detail: u32, down: bool, events: &mut Vec<OverlayEvent>) {
        let bit = match detail {
            50 => 1,
            62 => 2,
            _ => return,
        };
        let keys = if down {
            self.shift_keys | bit
        } else {
            self.shift_keys & !bit
        };
        self.update_snowball_input(self.prev_secondary, keys, events);
    }
}

impl OverlayBackend for X11OverlayBackend {
    fn backend_kind(&self) -> SessionBackend {
        SessionBackend::X11
    }

    fn overlay_targets(&self) -> Vec<OverlayTarget> {
        self.windows.values().map(|w| self.make_target(w)).collect()
    }

    fn pump_events(&mut self) -> Result<Vec<OverlayEvent>, PlatformError> {
        let mut events = Vec::new();
        let mut windows_dirty = self.tracked_clients.is_empty();
        let mut cursor_dirty = false;

        while let Some(ev) = self
            .conn
            .poll_for_event()
            .map_err(|e| PlatformError::InitFailed(format!("X11 event poll error: {e}")))?
        {
            match ev {
                Event::ConfigureNotify(cfg) => {
                    if let Some(win) = self
                        .windows
                        .values_mut()
                        .find(|w| w.window_id == cfg.window)
                    {
                        let new_w = u32::from(cfg.width).max(1);
                        let new_h = u32::from(cfg.height).max(1);
                        if win.monitor.width != new_w || win.monitor.height != new_h {
                            win.monitor.width = new_w;
                            win.monitor.height = new_h;
                            events.push(OverlayEvent::SurfaceResized {
                                monitor_id: win.monitor.id,
                                width: new_w,
                                height: new_h,
                                scale_factor: win.monitor.scale_factor,
                            });
                        }
                    } else if self.tracked_clients.contains(&cfg.window) {
                        windows_dirty = true;
                    }
                }
                Event::PropertyNotify(prop) => {
                    let is_root_stacking = prop.window == self.root
                        && (prop.atom == self.atoms.net_client_list_stacking
                            || prop.atom == self.atoms.net_active_window);
                    let is_client_state = self.tracked_clients.contains(&prop.window)
                        && prop.atom == self.atoms.net_wm_state;
                    if is_root_stacking || is_client_state {
                        windows_dirty = true;
                    }
                }
                Event::DestroyNotify(d) if self.tracked_clients.contains(&d.window) => {
                    windows_dirty = true;
                }
                Event::UnmapNotify(u) if self.tracked_clients.contains(&u.window) => {
                    windows_dirty = true;
                }
                Event::MapNotify(m) if !self.is_own_window(m.window) => {
                    windows_dirty = true;
                }
                Event::XinputRawMotion(_) => {
                    cursor_dirty = true;
                }
                Event::XinputRawButtonPress(ev) if ev.detail == 1 => {
                    if !self.prev_cursor.left_down {
                        self.prev_cursor.left_down = true;
                        cursor_dirty = true;
                        if let Some((cursor, _)) = self.query_cursor_state()
                            && !self.pointer_over_settings(cursor.x, cursor.y)
                        {
                            events.push(OverlayEvent::LeftClick {
                                x: cursor.x,
                                y: cursor.y,
                            });
                        }
                    }
                }
                Event::XinputRawButtonRelease(ev) if ev.detail == 1 => {
                    self.prev_cursor.left_down = false;
                    cursor_dirty = true;
                }
                Event::XinputRawButtonPress(ev) if ev.detail == 3 => {
                    cursor_dirty = true;
                    self.update_snowball_input(true, self.shift_keys, &mut events);
                }
                Event::XinputRawButtonRelease(ev) if ev.detail == 3 => {
                    self.update_snowball_input(false, self.shift_keys, &mut events);
                }
                Event::XinputRawKeyPress(ev) => {
                    cursor_dirty = true;
                    self.update_shift_key(ev.detail, true, &mut events);
                }
                Event::XinputRawKeyRelease(ev) => {
                    self.update_shift_key(ev.detail, false, &mut events);
                }
                _ => {}
            }
        }

        if windows_dirty {
            let rects = self.query_stacking_windows();
            events.push(OverlayEvent::WindowsUpdated(rects));
        }

        let was_left_down = self.prev_cursor.left_down;
        if (cursor_dirty || !self.xinput2_enabled)
            && let Some((cursor, mask)) = self.query_cursor_state()
        {
            events.push(OverlayEvent::CursorUpdated(cursor));
            if !self.xinput2_enabled {
                if cursor.left_down
                    && !was_left_down
                    && !self.pointer_over_settings(cursor.x, cursor.y)
                {
                    events.push(OverlayEvent::LeftClick {
                        x: cursor.x,
                        y: cursor.y,
                    });
                }
                self.update_snowball_input(
                    mask.contains(KeyButMask::BUTTON3),
                    u8::from(mask.contains(KeyButMask::SHIFT)),
                    &mut events,
                );
            }
        }

        self.services.drain_events(&mut events);
        let (wp_init, has_wp) = self.services.wallpaper_state();
        self.backdrop_capture.set_wallpaper_state(wp_init, has_wp);
        self.backdrop_capture.drain_events(&mut events);
        Ok(events)
    }

    fn sync_tray_state(&self, paused: bool, preset: PresetKind) {
        self.services.sync_tray(paused, preset);
    }

    fn sync_tray_scene(&self, scene: &SceneConfig) {
        self.services.sync_tray_scene(scene);
    }

    fn sync_tray_effects(&self, garland: bool, sound: bool) {
        self.services.sync_tray_effects(garland, sound);
    }

    fn sync_tray_language(&mut self, language: Language) {
        self.services.sync_tray_language(language);
    }

    fn set_show_in_screenshots(&mut self, show: bool) {
        self.backdrop_capture.set_show_in_screenshots(show);
    }

    fn set_live_capture(&mut self, enabled: bool, fps: u32, show_in_screenshots: bool) {
        self.backdrop_capture
            .set_live_capture(enabled, fps, show_in_screenshots);
    }

    fn ack_surface_destroyed(&mut self, monitor_id: u64) {
        if let Some(win) = self.pending_destroy.remove(&monitor_id) {
            let _ = self.conn.destroy_window(win.window_id);
            let _ = self.conn.free_colormap(win.colormap_id);
            let _ = self.conn.flush();
        }
    }
}

impl Drop for X11OverlayBackend {
    fn drop(&mut self) {
        let all: Vec<X11OverlayWindow> = self
            .windows
            .drain()
            .map(|(_, v)| v)
            .chain(self.pending_destroy.drain().map(|(_, v)| v))
            .collect();
        for win in all {
            let _ = self.conn.destroy_window(win.window_id);
            let _ = self.conn.free_colormap(win.colormap_id);
        }
        let _ = self.conn.flush();
    }
}

fn read_wm_class(conn: &XCBConnection, xid: u32) -> String {
    let Ok(cookie) = conn.get_property(false, xid, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
    else {
        return String::new();
    };
    let Ok(reply) = cookie.reply() else {
        return String::new();
    };
    let parts: Vec<&[u8]> = reply
        .value
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .collect();
    parts
        .last()
        .or_else(|| parts.first())
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
        .unwrap_or_default()
}

fn find_argb32_visual(screen: &xproto::Screen) -> Option<u32> {
    for depth in &screen.allowed_depths {
        if depth.depth == 32 {
            for visual in &depth.visuals {
                if visual.class == VisualClass::TRUE_COLOR && visual.bits_per_rgb_value >= 8 {
                    return Some(visual.visual_id);
                }
            }
        }
    }
    None
}

fn intern_atom(conn: &XCBConnection, name: &[u8]) -> Result<u32, PlatformError> {
    let reply = conn
        .intern_atom(false, name)
        .map_err(|e| PlatformError::InitFailed(format!("intern_atom request: {e}")))?
        .reply()
        .map_err(|e| PlatformError::InitFailed(format!("intern_atom reply: {e}")))?;
    Ok(reply.atom)
}

fn set_ewmh_overlay_atoms(conn: &XCBConnection, window_id: u32) -> Result<(), PlatformError> {
    let wm_type = intern_atom(conn, b"_NET_WM_WINDOW_TYPE")?;
    let wm_type_dock = intern_atom(conn, b"_NET_WM_WINDOW_TYPE_DOCK")?;
    conn.change_property32(
        PropMode::REPLACE,
        window_id,
        wm_type,
        AtomEnum::ATOM,
        &[wm_type_dock],
    )
    .map_err(|e| PlatformError::InitFailed(format!("set _NET_WM_WINDOW_TYPE: {e}")))?;

    let wm_state = intern_atom(conn, b"_NET_WM_STATE")?;
    let state_atoms = [
        intern_atom(conn, b"_NET_WM_STATE_ABOVE")?,
        intern_atom(conn, b"_NET_WM_STATE_STICKY")?,
        intern_atom(conn, b"_NET_WM_STATE_SKIP_TASKBAR")?,
        intern_atom(conn, b"_NET_WM_STATE_SKIP_PAGER")?,
    ];
    conn.change_property32(
        PropMode::REPLACE,
        window_id,
        wm_state,
        AtomEnum::ATOM,
        &state_atoms,
    )
    .map_err(|e| PlatformError::InitFailed(format!("set _NET_WM_STATE: {e}")))?;

    let wm_class = b"desktopeffects\0desktopeffects\0";
    conn.change_property8(
        PropMode::REPLACE,
        window_id,
        AtomEnum::WM_CLASS,
        AtomEnum::STRING,
        wm_class,
    )
    .map_err(|e| PlatformError::InitFailed(format!("set WM_CLASS: {e}")))?;

    Ok(())
}

fn query_x11_monitors(
    conn: &XCBConnection,
    root: u32,
    screen: &xproto::Screen,
) -> Result<Vec<MonitorInfo>, PlatformError> {
    let mut result = Vec::new();
    let mut refresh_by_output: HashMap<u32, f32> = HashMap::new();

    if randr::query_version(conn, 1, 5)
        .ok()
        .and_then(|c| c.reply().ok())
        .is_some()
    {
        if let Ok(res_cookie) = randr::get_screen_resources_current(conn, root)
            && let Ok(res) = res_cookie.reply()
        {
            let mode_hz: HashMap<u32, f32> = res
                .modes
                .iter()
                .filter_map(|m| {
                    let total = f64::from(m.htotal) * f64::from(m.vtotal);
                    if total > 0.0 {
                        Some((m.id, (f64::from(m.dot_clock) / total) as f32))
                    } else {
                        None
                    }
                })
                .collect();

            for &crtc in &res.crtcs {
                if let Ok(c_cookie) = randr::get_crtc_info(conn, crtc, res.config_timestamp)
                    && let Ok(info) = c_cookie.reply()
                    && let Some(&hz) = mode_hz.get(&info.mode)
                {
                    for &out in &info.outputs {
                        refresh_by_output.insert(out, hz);
                    }
                }
            }
        }

        if let Ok(mon_cookie) = randr::get_monitors(conn, root, true)
            && let Ok(reply) = mon_cookie.reply()
        {
            for (idx, m) in reply.monitors.into_iter().enumerate() {
                let name = conn
                    .get_atom_name(m.name)
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .map(|r| String::from_utf8_lossy(&r.name).into_owned())
                    .unwrap_or_else(|| format!("X11-{idx}"));

                let refresh_hz = m
                    .outputs
                    .first()
                    .and_then(|out| refresh_by_output.get(out).copied())
                    .unwrap_or(60.0);

                result.push(MonitorInfo {
                    id: u64::from(m.name),
                    name,
                    x: i32::from(m.x),
                    y: i32::from(m.y),
                    width: u32::from(m.width),
                    height: u32::from(m.height),
                    scale_factor: 1.0,
                    refresh_hz,
                });
            }
        }
    }

    if result.is_empty() {
        result.push(MonitorInfo {
            id: 1,
            name: "X11-0".to_string(),
            x: 0,
            y: 0,
            width: u32::from(screen.width_in_pixels),
            height: u32::from(screen.height_in_pixels),
            scale_factor: 1.0,
            refresh_hz: 60.0,
        });
    }

    let _ = NonZeroI32::MIN;
    Ok(result)
}
