//! Runtime-loaded (`dlopen`) PipeWire video capture receiver for Linux Wayland Tier 3
//! live screen backdrop refraction (`LiquidGlassMode::LiveScreen`).
//!
//! Uses `libc::dlopen("libpipewire-0.3.so.0")` so the project compiles cleanly on any Linux
//! host or CI runner without requiring `libpipewire-dev` C headers at build time.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::os::fd::{IntoRawFd, OwnedFd};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use de_core::types::BackdropImage;

use crate::backdrop_common::{MAX_LIVE_HEIGHT, MAX_LIVE_WIDTH, fit_dimensions};

// ---------------------------------------------------------------------------
// Verified SPA & PipeWire ABI constants (from libpipewire-0.3.so.0 pw_type_info)
// ---------------------------------------------------------------------------

const SPA_DIRECTION_INPUT: u32 = 0;

const SPA_TYPE_ID: u32 = 3;
const SPA_TYPE_INT: u32 = 4;
const SPA_TYPE_RECTANGLE: u32 = 10;
const SPA_TYPE_FRACTION: u32 = 11;
const SPA_TYPE_OBJECT: u32 = 15;
const SPA_TYPE_CHOICE: u32 = 19;

const SPA_TYPE_OBJECT_FORMAT: u32 = 0x40003;
const SPA_TYPE_OBJECT_PARAM_BUFFERS: u32 = 0x40004;

const SPA_CHOICE_RANGE: u32 = 1;
const SPA_CHOICE_ENUM: u32 = 3;
const SPA_CHOICE_FLAGS: u32 = 4;

const SPA_PARAM_ENUM_FORMAT: u32 = 3;
const SPA_PARAM_FORMAT: u32 = 4;
const SPA_PARAM_BUFFERS: u32 = 5;

const SPA_PARAM_BUFFERS_DATA_TYPE: u32 = 6;

const SPA_FORMAT_MEDIA_TYPE: u32 = 1;
const SPA_FORMAT_MEDIA_SUBTYPE: u32 = 2;
const SPA_FORMAT_VIDEO_FORMAT: u32 = 0x20001;
const SPA_FORMAT_VIDEO_SIZE: u32 = 0x20003;
const SPA_FORMAT_VIDEO_FRAMERATE: u32 = 0x20004;

const SPA_MEDIA_TYPE_VIDEO: u32 = 2;
const SPA_MEDIA_SUBTYPE_RAW: u32 = 1;

const SPA_VIDEO_FORMAT_RGBX: u32 = 7;
const SPA_VIDEO_FORMAT_BGRX: u32 = 8;
const SPA_VIDEO_FORMAT_XRGB: u32 = 9;
const SPA_VIDEO_FORMAT_XBGR: u32 = 10;
const SPA_VIDEO_FORMAT_RGBA: u32 = 11;
const SPA_VIDEO_FORMAT_BGRA: u32 = 12;
const SPA_VIDEO_FORMAT_ARGB: u32 = 13;
const SPA_VIDEO_FORMAT_ABGR: u32 = 14;

const SPA_DATA_MEM_PTR: u32 = 1;
const SPA_DATA_MEM_FD: u32 = 2;

const SPA_CHUNK_FLAG_CORRUPTED: i32 = 1 << 0;

const PW_VERSION_STREAM_EVENTS: u32 = 2;
const PW_STREAM_FLAG_AUTOCONNECT: u32 = 1 << 0;
const PW_STREAM_FLAG_MAP_BUFFERS: u32 = 1 << 2;

// ---------------------------------------------------------------------------
// PipeWire & SPA C ABI structs
// ---------------------------------------------------------------------------

#[repr(C)]
struct SpaList {
    next: *mut SpaList,
    prev: *mut SpaList,
}

#[repr(C)]
struct SpaCallbacks {
    funcs: *const c_void,
    data: *mut c_void,
}

#[repr(C)]
struct SpaHook {
    link: SpaList,
    cb: SpaCallbacks,
    removed: Option<unsafe extern "C" fn(*mut SpaHook)>,
    priv_: *mut c_void,
}

impl SpaHook {
    const fn zeroed() -> Self {
        Self {
            link: SpaList {
                next: ptr::null_mut(),
                prev: ptr::null_mut(),
            },
            cb: SpaCallbacks {
                funcs: ptr::null(),
                data: ptr::null_mut(),
            },
            removed: None,
            priv_: ptr::null_mut(),
        }
    }
}

#[repr(C)]
struct SpaChunk {
    offset: u32,
    size: u32,
    stride: i32,
    flags: i32,
}

#[repr(C)]
struct SpaData {
    type_: u32,
    flags: u32,
    fd: i64,
    mapoffset: u32,
    maxsize: u32,
    data: *mut c_void,
    chunk: *mut SpaChunk,
}

#[repr(C)]
struct SpaBuffer {
    n_metas: u32,
    n_datas: u32,
    metas: *mut c_void,
    datas: *mut SpaData,
}

#[repr(C)]
struct PwBuffer {
    buffer: *mut SpaBuffer,
    user_data: *mut c_void,
    size: u64,
    requested: u64,
    time: u64,
}

#[repr(C)]
struct PwStreamEvents {
    version: u32,
    destroy: Option<unsafe extern "C" fn(*mut c_void)>,
    state_changed: Option<unsafe extern "C" fn(*mut c_void, c_int, c_int, *const c_char)>,
    control_info: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    io_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *mut c_void, u32)>,
    param_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    add_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
    remove_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
    process: Option<unsafe extern "C" fn(*mut c_void)>,
    drained: Option<unsafe extern "C" fn(*mut c_void)>,
    command: Option<unsafe extern "C" fn(*mut c_void, *const c_void)>,
    trigger_done: Option<unsafe extern "C" fn(*mut c_void)>,
}

#[repr(C)]
struct PwThreadLoop {
    _private: [u8; 0],
}

#[repr(C)]
struct PwLoop {
    _private: [u8; 0],
}

#[repr(C)]
struct PwContext {
    _private: [u8; 0],
}

#[repr(C)]
struct PwCore {
    _private: [u8; 0],
}

#[repr(C)]
struct PwProperties {
    _private: [u8; 0],
}

#[repr(C)]
struct PwStream {
    _private: [u8; 0],
}

// ---------------------------------------------------------------------------
// Dynamic loader for `libpipewire-0.3.so.0`
// ---------------------------------------------------------------------------

struct PwApi {
    _lib_handle: usize,
    pw_init: unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char),
    pw_thread_loop_new: unsafe extern "C" fn(*const c_char, *const c_void) -> *mut PwThreadLoop,
    pw_thread_loop_destroy: unsafe extern "C" fn(*mut PwThreadLoop),
    pw_thread_loop_get_loop: unsafe extern "C" fn(*mut PwThreadLoop) -> *mut PwLoop,
    pw_thread_loop_start: unsafe extern "C" fn(*mut PwThreadLoop) -> c_int,
    pw_thread_loop_stop: unsafe extern "C" fn(*mut PwThreadLoop),
    pw_thread_loop_lock: unsafe extern "C" fn(*mut PwThreadLoop),
    pw_thread_loop_unlock: unsafe extern "C" fn(*mut PwThreadLoop),
    pw_context_new: unsafe extern "C" fn(*mut PwLoop, *mut PwProperties, usize) -> *mut PwContext,
    pw_context_destroy: unsafe extern "C" fn(*mut PwContext),
    pw_context_connect_fd:
        unsafe extern "C" fn(*mut PwContext, c_int, *mut PwProperties, usize) -> *mut PwCore,
    pw_core_disconnect: unsafe extern "C" fn(*mut PwCore) -> c_int,
    pw_properties_new_string: unsafe extern "C" fn(*const c_char) -> *mut PwProperties,
    pw_stream_new:
        unsafe extern "C" fn(*mut PwCore, *const c_char, *mut PwProperties) -> *mut PwStream,
    pw_stream_add_listener:
        unsafe extern "C" fn(*mut PwStream, *mut SpaHook, *const PwStreamEvents, *mut c_void),
    pw_stream_connect: unsafe extern "C" fn(
        *mut PwStream,
        u32,
        u32,
        u32,
        *const *const c_void,
        u32,
    ) -> c_int,
    pw_stream_update_params:
        unsafe extern "C" fn(*mut PwStream, *const *const c_void, u32) -> c_int,
    pw_stream_dequeue_buffer: unsafe extern "C" fn(*mut PwStream) -> *mut PwBuffer,
    pw_stream_queue_buffer: unsafe extern "C" fn(*mut PwStream, *mut PwBuffer) -> c_int,
    pw_stream_disconnect: unsafe extern "C" fn(*mut PwStream) -> c_int,
    pw_stream_destroy: unsafe extern "C" fn(*mut PwStream),
}

// Function pointers and process-global dlopen handle are thread-safe to share.
unsafe impl Send for PwApi {}
unsafe impl Sync for PwApi {}

static PW_API: OnceLock<Result<PwApi, String>> = OnceLock::new();

unsafe fn load_sym<T: Copy>(handle: *mut c_void, name: &CStr) -> Result<T, String> {
    let ptr = unsafe { libc::dlsym(handle, name.as_ptr()) };
    if ptr.is_null() {
        return Err(format!(
            "missing PipeWire symbol {}",
            name.to_string_lossy()
        ));
    }
    Ok(unsafe { std::mem::transmute_copy(&ptr) })
}

fn pipewire_api() -> Result<&'static PwApi, &'static str> {
    let res = PW_API.get_or_init(|| unsafe {
        let handle = libc::dlopen(
            c"libpipewire-0.3.so.0".as_ptr(),
            libc::RTLD_LAZY | libc::RTLD_LOCAL,
        );
        if handle.is_null() {
            return Err("libpipewire-0.3.so.0 not found".to_string());
        }
        let api = PwApi {
            _lib_handle: handle as usize,
            pw_init: load_sym(handle, c"pw_init")?,
            pw_thread_loop_new: load_sym(handle, c"pw_thread_loop_new")?,
            pw_thread_loop_destroy: load_sym(handle, c"pw_thread_loop_destroy")?,
            pw_thread_loop_get_loop: load_sym(handle, c"pw_thread_loop_get_loop")?,
            pw_thread_loop_start: load_sym(handle, c"pw_thread_loop_start")?,
            pw_thread_loop_stop: load_sym(handle, c"pw_thread_loop_stop")?,
            pw_thread_loop_lock: load_sym(handle, c"pw_thread_loop_lock")?,
            pw_thread_loop_unlock: load_sym(handle, c"pw_thread_loop_unlock")?,
            pw_context_new: load_sym(handle, c"pw_context_new")?,
            pw_context_destroy: load_sym(handle, c"pw_context_destroy")?,
            pw_context_connect_fd: load_sym(handle, c"pw_context_connect_fd")?,
            pw_core_disconnect: load_sym(handle, c"pw_core_disconnect")?,
            pw_properties_new_string: load_sym(handle, c"pw_properties_new_string")?,
            pw_stream_new: load_sym(handle, c"pw_stream_new")?,
            pw_stream_add_listener: load_sym(handle, c"pw_stream_add_listener")?,
            pw_stream_connect: load_sym(handle, c"pw_stream_connect")?,
            pw_stream_update_params: load_sym(handle, c"pw_stream_update_params")?,
            pw_stream_dequeue_buffer: load_sym(handle, c"pw_stream_dequeue_buffer")?,
            pw_stream_queue_buffer: load_sym(handle, c"pw_stream_queue_buffer")?,
            pw_stream_disconnect: load_sym(handle, c"pw_stream_disconnect")?,
            pw_stream_destroy: load_sym(handle, c"pw_stream_destroy")?,
        };
        (api.pw_init)(ptr::null_mut(), ptr::null_mut());
        Ok(api)
    });
    res.as_ref().map_err(|s| s.as_str())
}

/// Returns `true` when `libpipewire-0.3.so.0` and all required symbols are available at runtime.
pub fn is_pipewire_available() -> bool {
    pipewire_api().is_ok()
}

// ---------------------------------------------------------------------------
// SPA POD builder & parser (8-byte aligned, little-endian)
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct PodBuilder {
    buf: Vec<u8>,
}

impl PodBuilder {
    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(512),
        }
    }

    fn push_u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_ne_bytes());
    }

    fn push_i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_ne_bytes());
    }

    fn pad_to_8(&mut self) {
        while !self.buf.len().is_multiple_of(8) {
            self.buf.push(0);
        }
    }

    fn write_u32_at(&mut self, offset: usize, v: u32) {
        self.buf[offset..offset + 4].copy_from_slice(&v.to_ne_bytes());
    }

    fn start_object(&mut self, obj_type: u32, obj_id: u32) -> usize {
        self.pad_to_8();
        let start = self.buf.len();
        self.push_u32(0); // patched pod.size
        self.push_u32(SPA_TYPE_OBJECT);
        self.push_u32(obj_type);
        self.push_u32(obj_id);
        start
    }

    fn end_object(&mut self, start: usize) {
        let body_size = (self.buf.len() - start - 8) as u32;
        self.write_u32_at(start, body_size);
        self.pad_to_8();
    }

    fn push_prop_id(&mut self, key: u32, val: u32) {
        self.pad_to_8();
        self.push_u32(key);
        self.push_u32(0); // prop flags
        self.push_u32(4); // pod.size
        self.push_u32(SPA_TYPE_ID);
        self.push_u32(val);
        self.pad_to_8();
    }

    fn push_prop_choice_ids(&mut self, key: u32, choice_type: u32, vals: &[u32]) {
        self.pad_to_8();
        self.push_u32(key);
        self.push_u32(0);
        let pod_size = (16 + vals.len() * 4) as u32;
        self.push_u32(pod_size);
        self.push_u32(SPA_TYPE_CHOICE);
        self.push_u32(choice_type);
        self.push_u32(0); // choice flags
        self.push_u32(4); // child.size
        self.push_u32(SPA_TYPE_ID);
        for &v in vals {
            self.push_u32(v);
        }
        self.pad_to_8();
    }

    fn push_prop_choice_flags_i32(&mut self, key: u32, mask: i32) {
        self.pad_to_8();
        self.push_u32(key);
        self.push_u32(0);
        let pod_size = (16 + 4) as u32;
        self.push_u32(pod_size);
        self.push_u32(SPA_TYPE_CHOICE);
        self.push_u32(SPA_CHOICE_FLAGS);
        self.push_u32(0);
        self.push_u32(4);
        self.push_u32(SPA_TYPE_INT);
        self.push_i32(mask);
        self.pad_to_8();
    }

    fn push_prop_choice_rect_range(
        &mut self,
        key: u32,
        default: (u32, u32),
        min: (u32, u32),
        max: (u32, u32),
    ) {
        self.pad_to_8();
        self.push_u32(key);
        self.push_u32(0);
        let pod_size = (16 + 3 * 8) as u32;
        self.push_u32(pod_size);
        self.push_u32(SPA_TYPE_CHOICE);
        self.push_u32(SPA_CHOICE_RANGE);
        self.push_u32(0);
        self.push_u32(8);
        self.push_u32(SPA_TYPE_RECTANGLE);
        for (w, h) in [default, min, max] {
            self.push_u32(w);
            self.push_u32(h);
        }
        self.pad_to_8();
    }

    fn push_prop_choice_frac_range(
        &mut self,
        key: u32,
        default: (u32, u32),
        min: (u32, u32),
        max: (u32, u32),
    ) {
        self.pad_to_8();
        self.push_u32(key);
        self.push_u32(0);
        let pod_size = (16 + 3 * 8) as u32;
        self.push_u32(pod_size);
        self.push_u32(SPA_TYPE_CHOICE);
        self.push_u32(SPA_CHOICE_RANGE);
        self.push_u32(0);
        self.push_u32(8);
        self.push_u32(SPA_TYPE_FRACTION);
        for (n, d) in [default, min, max] {
            self.push_u32(n);
            self.push_u32(d);
        }
        self.pad_to_8();
    }

    fn into_aligned_words(mut self) -> Vec<u64> {
        self.pad_to_8();
        let (chunks, _) = self.buf.as_chunks::<8>();
        chunks.iter().copied().map(u64::from_ne_bytes).collect()
    }
}

/// Builds a `SPA_PARAM_EnumFormat` pod requesting raw 32-bit RGB/BGR video frames.
fn build_enum_format_pod(fps: u32) -> Vec<u64> {
    let mut b = PodBuilder::new();
    let obj = b.start_object(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_ENUM_FORMAT);
    b.push_prop_id(SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_VIDEO);
    b.push_prop_id(SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
    // First value is default, followed by alternatives (KWin prefers BGRx / BGRA).
    b.push_prop_choice_ids(
        SPA_FORMAT_VIDEO_FORMAT,
        SPA_CHOICE_ENUM,
        &[
            SPA_VIDEO_FORMAT_BGRX,
            SPA_VIDEO_FORMAT_BGRX,
            SPA_VIDEO_FORMAT_BGRA,
            SPA_VIDEO_FORMAT_RGBX,
            SPA_VIDEO_FORMAT_RGBA,
            SPA_VIDEO_FORMAT_XRGB,
            SPA_VIDEO_FORMAT_ARGB,
            SPA_VIDEO_FORMAT_XBGR,
            SPA_VIDEO_FORMAT_ABGR,
        ],
    );
    b.push_prop_choice_rect_range(SPA_FORMAT_VIDEO_SIZE, (1920, 1080), (1, 1), (8192, 8192));
    b.push_prop_choice_frac_range(
        SPA_FORMAT_VIDEO_FRAMERATE,
        (fps.clamp(5, 60), 1),
        (0, 1),
        (1000, 1),
    );
    b.end_object(obj);
    b.into_aligned_words()
}

/// Builds a `SPA_PARAM_Buffers` pod requesting CPU-mappable shared memory (`MemFd` | `MemPtr`).
fn build_shm_buffers_pod() -> Vec<u64> {
    let mut b = PodBuilder::new();
    let obj = b.start_object(SPA_TYPE_OBJECT_PARAM_BUFFERS, SPA_PARAM_BUFFERS);
    let mask = (1i32 << SPA_DATA_MEM_FD) | (1i32 << SPA_DATA_MEM_PTR);
    b.push_prop_choice_flags_i32(SPA_PARAM_BUFFERS_DATA_TYPE, mask);
    b.end_object(obj);
    b.into_aligned_words()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PixelFormat {
    Bgrx,
    Rgbx,
    Xrgb,
    Xbgr,
}

impl PixelFormat {
    fn from_spa_video_format(id: u32) -> Option<Self> {
        match id {
            SPA_VIDEO_FORMAT_BGRX | SPA_VIDEO_FORMAT_BGRA => Some(Self::Bgrx),
            SPA_VIDEO_FORMAT_RGBX | SPA_VIDEO_FORMAT_RGBA => Some(Self::Rgbx),
            SPA_VIDEO_FORMAT_XRGB | SPA_VIDEO_FORMAT_ARGB => Some(Self::Xrgb),
            SPA_VIDEO_FORMAT_XBGR | SPA_VIDEO_FORMAT_ABGR => Some(Self::Xbgr),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VideoFormatInfo {
    pixel_format: PixelFormat,
    width: u32,
    height: u32,
}

fn read_u32_ne(bytes: &[u8], off: usize) -> Option<u32> {
    let slice = bytes.get(off..off + 4)?;
    Some(u32::from_ne_bytes(slice.try_into().ok()?))
}

fn align8(n: usize) -> usize {
    (n + 7) & !7
}

/// Unwraps either a direct POD value `(val_type, payload)` or a `SPA_TYPE_Choice` wrapper,
/// returning `(inner_type, first_element_bytes)`.
fn unwrap_pod_or_choice(val_bytes: &[u8]) -> Option<(u32, &[u8])> {
    let pod_size = read_u32_ne(val_bytes, 0)? as usize;
    let pod_type = read_u32_ne(val_bytes, 4)?;
    let body = val_bytes.get(8..8 + pod_size)?;
    if pod_type != SPA_TYPE_CHOICE {
        return Some((pod_type, body));
    }
    // Choice body: choice_type(4), flags(4), child.size(4), child.type(4), elements...
    let _choice_type = read_u32_ne(body, 0)?;
    let child_size = read_u32_ne(body, 8)? as usize;
    let child_type = read_u32_ne(body, 12)?;
    let first_elem = body.get(16..16 + child_size)?;
    Some((child_type, first_elem))
}

fn parse_video_format_pod(bytes: &[u8]) -> Option<VideoFormatInfo> {
    let pod_size = read_u32_ne(bytes, 0)? as usize;
    let pod_type = read_u32_ne(bytes, 4)?;
    if pod_type != SPA_TYPE_OBJECT || bytes.len() < 8 + pod_size || pod_size < 8 {
        return None;
    }
    let obj_type = read_u32_ne(bytes, 8)?;
    if obj_type != SPA_TYPE_OBJECT_FORMAT {
        return None;
    }

    let mut media_type = None;
    let mut media_subtype = None;
    let mut pixel_format = None;
    let mut size = None;

    let end = 8 + pod_size;
    let mut off = 16usize; // past spa_pod(8) + spa_pod_object_body(8)
    while off + 16 <= end {
        let key = read_u32_ne(bytes, off)?;
        let _flags = read_u32_ne(bytes, off + 4)?;
        let val_pod_size = read_u32_ne(bytes, off + 8)? as usize;
        let val_total = 8usize.checked_add(val_pod_size)?;
        let val_end = (off + 8).checked_add(val_total)?;
        if val_end > end {
            break;
        }
        let val_slice = &bytes[off + 8..val_end];
        if let Some((inner_type, payload)) = unwrap_pod_or_choice(val_slice) {
            match key {
                SPA_FORMAT_MEDIA_TYPE if inner_type == SPA_TYPE_ID => {
                    media_type = read_u32_ne(payload, 0);
                }
                SPA_FORMAT_MEDIA_SUBTYPE if inner_type == SPA_TYPE_ID => {
                    media_subtype = read_u32_ne(payload, 0);
                }
                SPA_FORMAT_VIDEO_FORMAT if inner_type == SPA_TYPE_ID => {
                    pixel_format =
                        read_u32_ne(payload, 0).and_then(PixelFormat::from_spa_video_format);
                }
                SPA_FORMAT_VIDEO_SIZE if inner_type == SPA_TYPE_RECTANGLE => {
                    if let (Some(w), Some(h)) = (read_u32_ne(payload, 0), read_u32_ne(payload, 4)) {
                        size = Some((w, h));
                    }
                }
                _ => {}
            }
        }
        let next = off.checked_add(8)?.checked_add(align8(val_total))?;
        if next <= off {
            break;
        }
        off = next;
    }

    if media_type != Some(SPA_MEDIA_TYPE_VIDEO) || media_subtype != Some(SPA_MEDIA_SUBTYPE_RAW) {
        return None;
    }
    let (width, height) = size?;
    if width == 0 || height == 0 {
        return None;
    }
    Some(VideoFormatInfo {
        pixel_format: pixel_format?,
        width,
        height,
    })
}

/// Converts and downscales a strided 32-bit raw PipeWire video frame into a `<= 960x540`
/// opaque RGBA8 buffer in a single pass with zero intermediate full-res copies.
fn convert_and_downscale_frame(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    stride: usize,
    fmt: PixelFormat,
) -> Option<(u32, u32, Vec<u8>)> {
    if src_w == 0 || src_h == 0 || stride < (src_w as usize).saturating_mul(4) {
        return None;
    }
    let required = (src_h as usize)
        .checked_sub(1)?
        .checked_mul(stride)?
        .checked_add((src_w as usize).checked_mul(4)?)?;
    if src.len() < required {
        return None;
    }

    let (dst_w, dst_h) = fit_dimensions(src_w, src_h, MAX_LIVE_WIDTH, MAX_LIVE_HEIGHT);
    if dst_w == 0 || dst_h == 0 {
        return None;
    }

    let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    let sw = src_w as u64;
    let sh = src_h as u64;
    let dw = dst_w as u64;
    let dh = dst_h as u64;

    for y in 0..dst_h {
        let sy = (((u64::from(y) * sh) + sh / 2) / dh).min(sh - 1) as usize;
        let row = &src[sy * stride..sy * stride + (src_w as usize) * 4];
        let dst_row = &mut out[(y as usize) * (dst_w as usize) * 4..];

        for x in 0..dst_w {
            let sx = (((u64::from(x) * sw) + sw / 2) / dw).min(sw - 1) as usize;
            let sp = sx * 4;
            let dp = (x as usize) * 4;
            let (r, g, b) = match fmt {
                PixelFormat::Bgrx => (row[sp + 2], row[sp + 1], row[sp]),
                PixelFormat::Rgbx => (row[sp], row[sp + 1], row[sp + 2]),
                PixelFormat::Xrgb => (row[sp + 1], row[sp + 2], row[sp + 3]),
                PixelFormat::Xbgr => (row[sp + 3], row[sp + 2], row[sp + 1]),
            };
            dst_row[dp] = r;
            dst_row[dp + 1] = g;
            dst_row[dp + 2] = b;
            dst_row[dp + 3] = 255;
        }
    }

    Some((dst_w, dst_h, out))
}

// ---------------------------------------------------------------------------
// Stream callback state & receiver session
// ---------------------------------------------------------------------------

/// Stream binding pairing a PipeWire portal node ID with a `MonitorInfo.id`.
#[derive(Debug, Clone, Copy)]
pub struct PipeWireStreamTarget {
    pub node_id: u32,
    pub monitor_id: u64,
}

struct StreamCallbackState {
    api: &'static PwApi,
    stream: *mut PwStream,
    hook: SpaHook,
    monitor_id: u64,
    format: Option<VideoFormatInfo>,
    fps_atomic: Arc<AtomicU32>,
    paused_flag: Arc<AtomicBool>,
    includes_overlay: Arc<AtomicBool>,
    latest_frames: Arc<Mutex<HashMap<u64, BackdropImage>>>,
    revision_counter: Arc<AtomicU64>,
    last_frame_at: Option<Instant>,
}

unsafe extern "C" fn on_stream_state_changed(
    userdata: *mut c_void,
    old: c_int,
    state: c_int,
    error: *const c_char,
) {
    if userdata.is_null() {
        return;
    }
    let st = unsafe { &*(userdata as *const StreamCallbackState) };
    let err_str = if error.is_null() {
        ""
    } else {
        unsafe { CStr::from_ptr(error) }.to_str().unwrap_or("")
    };
    if !err_str.is_empty() {
        tracing::warn!(
            monitor_id = st.monitor_id,
            old,
            state,
            error = err_str,
            "PipeWire live backdrop stream error"
        );
    } else {
        tracing::debug!(
            monitor_id = st.monitor_id,
            old,
            state,
            "PipeWire live backdrop stream state changed"
        );
    }
}

unsafe extern "C" fn on_stream_param_changed(
    userdata: *mut c_void,
    id: u32,
    param: *const c_void,
) {
    if userdata.is_null() || param.is_null() || id != SPA_PARAM_FORMAT {
        return;
    }
    let st = unsafe { &mut *(userdata as *mut StreamCallbackState) };
    // Read the 8-byte SPA POD header first to obtain total size safely.
    let header = unsafe { std::slice::from_raw_parts(param as *const u8, 8) };
    let Some(pod_size) = read_u32_ne(header, 0) else {
        return;
    };
    if pod_size > 1024 * 1024 {
        return;
    }
    let pod_bytes =
        unsafe { std::slice::from_raw_parts(param as *const u8, 8 + pod_size as usize) };
    let Some(info) = parse_video_format_pod(pod_bytes) else {
        tracing::debug!(
            monitor_id = st.monitor_id,
            "Ignoring unsupported PipeWire video format param"
        );
        return;
    };

    st.format = Some(info);
    tracing::info!(
        monitor_id = st.monitor_id,
        width = info.width,
        height = info.height,
        format = ?info.pixel_format,
        "Negotiated PipeWire live backdrop stream format"
    );

    // Explicitly request CPU-mappable shared memory buffers (`MemFd` | `MemPtr`) rather than DMA-BUF.
    let buffers_pod = build_shm_buffers_pod();
    let param_ptr = buffers_pod.as_ptr() as *const c_void;
    unsafe {
        let rc = (st.api.pw_stream_update_params)(st.stream, &param_ptr, 1);
        if rc < 0 {
            tracing::warn!(
                monitor_id = st.monitor_id,
                rc,
                "pw_stream_update_params(SPA_PARAM_Buffers) returned error"
            );
        }
    }
}

unsafe extern "C" fn on_stream_process(userdata: *mut c_void) {
    if userdata.is_null() {
        return;
    }
    let st = unsafe { &mut *(userdata as *mut StreamCallbackState) };
    let stream = st.stream;
    if stream.is_null() {
        return;
    }

    // Drain any queued buffers and keep only the newest frame to prevent latency buildup.
    let mut latest_buf: *mut PwBuffer = ptr::null_mut();
    loop {
        let next = unsafe { (st.api.pw_stream_dequeue_buffer)(stream) };
        if next.is_null() {
            break;
        }
        if !latest_buf.is_null() {
            unsafe {
                let _ = (st.api.pw_stream_queue_buffer)(stream, latest_buf);
            }
        }
        latest_buf = next;
    }

    if latest_buf.is_null() {
        return;
    }

    let should_process = if st.paused_flag.load(Ordering::Relaxed) {
        false
    } else if let Some(prev) = st.last_frame_at {
        let fps = st.fps_atomic.load(Ordering::Relaxed).clamp(5, 60);
        let min_interval = Duration::from_millis(u64::from(1000 / fps));
        prev.elapsed() >= min_interval
    } else {
        true
    };

    if should_process && let Some(fmt) = st.format {
        unsafe {
            process_pw_buffer(st, latest_buf, fmt);
        }
    }

    unsafe {
        let _ = (st.api.pw_stream_queue_buffer)(stream, latest_buf);
    }
}

unsafe fn process_pw_buffer(
    st: &mut StreamCallbackState,
    pw_buf: *mut PwBuffer,
    fmt: VideoFormatInfo,
) {
    let spa_buf = unsafe { (*pw_buf).buffer };
    if spa_buf.is_null() {
        return;
    }
    let n_datas = unsafe { (*spa_buf).n_datas };
    let datas_ptr = unsafe { (*spa_buf).datas };
    if n_datas == 0 || datas_ptr.is_null() {
        return;
    }

    let data = unsafe { &*datas_ptr };
    if data.chunk.is_null() {
        return;
    }
    let chunk = unsafe { &*data.chunk };
    if (chunk.flags & SPA_CHUNK_FLAG_CORRUPTED) != 0 || chunk.size == 0 {
        return;
    }

    let stride = if chunk.stride > 0 {
        chunk.stride as usize
    } else {
        (fmt.width as usize).saturating_mul(4)
    };
    let offset = chunk.offset as usize;
    let size = chunk.size as usize;

    let converted = if !data.data.is_null() {
        let max_len = data.maxsize as usize;
        if offset.saturating_add(size) <= max_len {
            let slice =
                unsafe { std::slice::from_raw_parts((data.data as *const u8).add(offset), size) };
            convert_and_downscale_frame(slice, fmt.width, fmt.height, stride, fmt.pixel_format)
        } else {
            None
        }
    } else if data.type_ == SPA_DATA_MEM_FD && data.fd >= 0 && data.maxsize > 0 {
        let map_len = (data.mapoffset as usize).saturating_add(data.maxsize as usize);
        let mapped = unsafe {
            libc::mmap(
                ptr::null_mut(),
                map_len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                data.fd as c_int,
                0,
            )
        };
        if mapped != libc::MAP_FAILED {
            let start = (data.mapoffset as usize).saturating_add(offset);
            let res = if start.saturating_add(size) <= map_len {
                let slice =
                    unsafe { std::slice::from_raw_parts((mapped as *const u8).add(start), size) };
                convert_and_downscale_frame(slice, fmt.width, fmt.height, stride, fmt.pixel_format)
            } else {
                None
            };
            unsafe {
                libc::munmap(mapped, map_len);
            }
            res
        } else {
            None
        }
    } else {
        None
    };

    if let Some((w, h, rgba)) = converted {
        st.last_frame_at = Some(Instant::now());
        let revision = st.revision_counter.fetch_add(1, Ordering::Relaxed) + 1;
        let image = BackdropImage {
            width: w,
            height: h,
            rgba8: Arc::from(rgba),
            revision,
            is_live: true,
            includes_overlay: st.includes_overlay.load(Ordering::Relaxed),
        };
        if let Ok(mut guard) = st.latest_frames.lock() {
            guard.insert(st.monitor_id, image);
        }
    }
}

static STREAM_EVENTS: PwStreamEvents = PwStreamEvents {
    version: PW_VERSION_STREAM_EVENTS,
    destroy: None,
    state_changed: Some(on_stream_state_changed),
    control_info: None,
    io_changed: None,
    param_changed: Some(on_stream_param_changed),
    add_buffer: None,
    remove_buffer: None,
    process: Some(on_stream_process),
    drained: None,
    command: None,
    trigger_done: None,
};

/// Active PipeWire thread loop receiving live video frames for one or more monitors.
///
/// Dropping this handle cleanly disconnects all streams, stops the PipeWire thread loop,
/// and frees all C resources without leaking file descriptors or dangling callbacks.
pub struct PipeWireReceiver {
    api: &'static PwApi,
    thread_loop: *mut PwThreadLoop,
    context: *mut PwContext,
    core: *mut PwCore,
    // Each `StreamCallbackState` must remain at a pinned heap address because PipeWire stores
    // raw pointers to both the struct (callback userdata) and its embedded `SpaHook`.
    #[allow(clippy::vec_box)]
    streams: Vec<Box<StreamCallbackState>>,
}

// Managed exclusively behind `Option<PipeWireReceiver>` and torn down cleanly under the
// PipeWire thread loop lock on `Drop`.
unsafe impl Send for PipeWireReceiver {}

impl PipeWireReceiver {
    /// Connects to the portal-provided PipeWire remote FD and attaches one capture stream per
    /// `(node_id, monitor_id)` target.
    pub fn start(
        pipewire_fd: OwnedFd,
        targets: &[PipeWireStreamTarget],
        fps_atomic: Arc<AtomicU32>,
        paused_flag: Arc<AtomicBool>,
        includes_overlay: Arc<AtomicBool>,
        latest_frames: Arc<Mutex<HashMap<u64, BackdropImage>>>,
    ) -> Result<Self, String> {
        if targets.is_empty() {
            return Err("ScreenCast portal returned no monitor streams".to_string());
        }
        let api = pipewire_api().map_err(str::to_string)?;

        let loop_name = CString::new("de-live-backdrop").unwrap();
        let thread_loop = unsafe { (api.pw_thread_loop_new)(loop_name.as_ptr(), ptr::null()) };
        if thread_loop.is_null() {
            return Err("pw_thread_loop_new failed".to_string());
        }

        unsafe {
            (api.pw_thread_loop_lock)(thread_loop);
        }

        if unsafe { (api.pw_thread_loop_start)(thread_loop) } < 0 {
            unsafe {
                (api.pw_thread_loop_unlock)(thread_loop);
                (api.pw_thread_loop_destroy)(thread_loop);
            }
            return Err("pw_thread_loop_start failed".to_string());
        }

        let pw_loop = unsafe { (api.pw_thread_loop_get_loop)(thread_loop) };
        let context = unsafe { (api.pw_context_new)(pw_loop, ptr::null_mut(), 0) };
        if context.is_null() {
            unsafe {
                (api.pw_thread_loop_unlock)(thread_loop);
                (api.pw_thread_loop_stop)(thread_loop);
                (api.pw_thread_loop_destroy)(thread_loop);
            }
            return Err("pw_context_new failed".to_string());
        }

        // `pw_context_connect_fd` takes ownership of the raw FD on success (and closes it on error).
        let raw_fd = pipewire_fd.into_raw_fd();
        let core = unsafe { (api.pw_context_connect_fd)(context, raw_fd, ptr::null_mut(), 0) };
        if core.is_null() {
            unsafe {
                (api.pw_context_destroy)(context);
                (api.pw_thread_loop_unlock)(thread_loop);
                (api.pw_thread_loop_stop)(thread_loop);
                (api.pw_thread_loop_destroy)(thread_loop);
            }
            return Err("pw_context_connect_fd failed".to_string());
        }

        let revision_counter = Arc::new(AtomicU64::new(0));
        let fps = fps_atomic.load(Ordering::Relaxed).clamp(5, 60);
        let enum_format_pod = build_enum_format_pod(fps);
        let mut streams = Vec::with_capacity(targets.len());

        for target in targets {
            let props_str =
                CString::new("media.type=Video media.category=Capture media.role=Screen").unwrap();
            let stream_name =
                CString::new(format!("desktopeffects-backdrop-{}", target.monitor_id)).unwrap();
            let props = unsafe { (api.pw_properties_new_string)(props_str.as_ptr()) };
            let stream = unsafe { (api.pw_stream_new)(core, stream_name.as_ptr(), props) };
            if stream.is_null() {
                tracing::warn!(
                    node_id = target.node_id,
                    monitor_id = target.monitor_id,
                    "pw_stream_new failed for monitor stream"
                );
                continue;
            }

            let mut state = Box::new(StreamCallbackState {
                api,
                stream,
                hook: SpaHook::zeroed(),
                monitor_id: target.monitor_id,
                format: None,
                fps_atomic: Arc::clone(&fps_atomic),
                paused_flag: Arc::clone(&paused_flag),
                includes_overlay: Arc::clone(&includes_overlay),
                latest_frames: Arc::clone(&latest_frames),
                revision_counter: Arc::clone(&revision_counter),
                last_frame_at: None,
            });

            let state_ptr = (&mut *state) as *mut StreamCallbackState;
            unsafe {
                (api.pw_stream_add_listener)(
                    stream,
                    &mut (*state_ptr).hook,
                    &STREAM_EVENTS,
                    state_ptr as *mut c_void,
                );
                let param_ptr = enum_format_pod.as_ptr() as *const c_void;
                let rc = (api.pw_stream_connect)(
                    stream,
                    SPA_DIRECTION_INPUT,
                    target.node_id,
                    PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS,
                    &param_ptr,
                    1,
                );
                if rc < 0 {
                    tracing::warn!(
                        node_id = target.node_id,
                        monitor_id = target.monitor_id,
                        rc,
                        "pw_stream_connect failed"
                    );
                    (api.pw_stream_destroy)(stream);
                    continue;
                }
            }
            streams.push(state);
        }

        unsafe {
            (api.pw_thread_loop_unlock)(thread_loop);
        }

        if streams.is_empty() {
            let receiver = Self {
                api,
                thread_loop,
                context,
                core,
                streams,
            };
            drop(receiver);
            return Err("failed to connect any PipeWire monitor capture stream".to_string());
        }

        tracing::info!(
            stream_count = streams.len(),
            fps,
            "Started PipeWire live screen backdrop receiver"
        );

        Ok(Self {
            api,
            thread_loop,
            context,
            core,
            streams,
        })
    }
}

impl Drop for PipeWireReceiver {
    fn drop(&mut self) {
        unsafe {
            (self.api.pw_thread_loop_lock)(self.thread_loop);
            for st in &mut self.streams {
                if !st.stream.is_null() {
                    let _ = (self.api.pw_stream_disconnect)(st.stream);
                    (self.api.pw_stream_destroy)(st.stream);
                    st.stream = ptr::null_mut();
                }
            }
            if !self.core.is_null() {
                let _ = (self.api.pw_core_disconnect)(self.core);
                self.core = ptr::null_mut();
            }
            if !self.context.is_null() {
                (self.api.pw_context_destroy)(self.context);
                self.context = ptr::null_mut();
            }
            (self.api.pw_thread_loop_unlock)(self.thread_loop);
            (self.api.pw_thread_loop_stop)(self.thread_loop);
            (self.api.pw_thread_loop_destroy)(self.thread_loop);
        }
        // Streams (holding SpaHook & callback userdata) are safely dropped AFTER thread_loop_stop.
        self.streams.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words_as_bytes(words: &[u64]) -> &[u8] {
        unsafe { std::slice::from_raw_parts(words.as_ptr() as *const u8, words.len() * 8) }
    }

    #[test]
    fn enum_format_pod_is_aligned_and_roundtrips_through_parser() {
        let pod = build_enum_format_pod(20);
        let bytes = words_as_bytes(&pod);
        assert!(bytes.len() >= 32);
        assert_eq!(bytes.len() % 8, 0);

        let parsed = parse_video_format_pod(bytes).expect("enum format pod should parse");
        assert_eq!(parsed.pixel_format, PixelFormat::Bgrx);
        assert_eq!(parsed.width, 1920);
        assert_eq!(parsed.height, 1080);
    }

    #[test]
    fn shm_buffers_pod_is_valid_object_pod() {
        let pod = build_shm_buffers_pod();
        let bytes = words_as_bytes(&pod);
        assert_eq!(bytes.len() % 8, 0);
        let pod_size = read_u32_ne(bytes, 0).unwrap() as usize;
        let pod_type = read_u32_ne(bytes, 4).unwrap();
        let obj_type = read_u32_ne(bytes, 8).unwrap();
        let obj_id = read_u32_ne(bytes, 12).unwrap();
        assert_eq!(pod_type, SPA_TYPE_OBJECT);
        assert_eq!(obj_type, SPA_TYPE_OBJECT_PARAM_BUFFERS);
        assert_eq!(obj_id, SPA_PARAM_BUFFERS);
        assert_eq!(8 + align8(pod_size), bytes.len());
    }

    #[test]
    fn parser_reads_fixed_format_pod() {
        let mut b = PodBuilder::new();
        let obj = b.start_object(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_FORMAT);
        b.push_prop_id(SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_VIDEO);
        b.push_prop_id(SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
        b.push_prop_id(SPA_FORMAT_VIDEO_FORMAT, SPA_VIDEO_FORMAT_BGRA);
        b.pad_to_8();
        b.push_u32(SPA_FORMAT_VIDEO_SIZE);
        b.push_u32(0);
        b.push_u32(8);
        b.push_u32(SPA_TYPE_RECTANGLE);
        b.push_u32(2560);
        b.push_u32(1440);
        b.end_object(obj);

        let words = b.into_aligned_words();
        let parsed = parse_video_format_pod(words_as_bytes(&words)).unwrap();
        assert_eq!(
            parsed,
            VideoFormatInfo {
                pixel_format: PixelFormat::Bgrx,
                width: 2560,
                height: 1440,
            }
        );
    }

    #[test]
    fn convert_and_downscale_handles_strided_bgrx_and_all_formats() {
        // 4x2 source with padded stride (20 bytes per row instead of 16).
        let stride = 20usize;
        let mut src = vec![0u8; stride * 2];
        // Pixel (0, 0) in BGRx: B=10, G=20, R=30, x=0
        src[0..4].copy_from_slice(&[10, 20, 30, 0]);
        // Pixel (3, 1) in BGRx: B=40, G=50, R=60, x=128
        let p = stride + 3 * 4;
        src[p..p + 4].copy_from_slice(&[40, 50, 60, 128]);

        let (w, h, out) =
            convert_and_downscale_frame(&src, 4, 2, stride, PixelFormat::Bgrx).unwrap();
        assert_eq!((w, h), (4, 2));
        assert_eq!(&out[0..4], &[30, 20, 10, 255]);
        let dst_p = (4 + 3) * 4;
        assert_eq!(&out[dst_p..dst_p + 4], &[60, 50, 40, 255]);

        // Verify downscaling cap on 1920x1080 -> 960x540.
        let hd = vec![0u8; 1920 * 1080 * 4];
        let (dw, dh, _) =
            convert_and_downscale_frame(&hd, 1920, 1080, 1920 * 4, PixelFormat::Rgbx).unwrap();
        assert_eq!((dw, dh), (MAX_LIVE_WIDTH, MAX_LIVE_HEIGHT));
    }
}
