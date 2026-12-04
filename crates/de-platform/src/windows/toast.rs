//! Windows Toast notification AppUserModelID (AUMID) registration.
//!
//! Registers `HKCU\Software\Classes\AppUserModelId\DesktopEffects` with a display name and
//! cached snowflake icon so Windows Toast notifications display as "DesktopEffects" instead
//! of falling back to `Windows PowerShell`.

use std::path::PathBuf;
use std::sync::OnceLock;

use de_core::icon::generate_snowflake_rgba;
use directories::ProjectDirs;
use image::{ImageFormat, RgbaImage};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
    RegCreateKeyExW, RegSetValueExW,
};
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::core::{PCWSTR, w};

/// Stable AppUserModelID used for Windows taskbar grouping and Toast notifications.
pub const WINDOWS_APP_USER_MODEL_ID: &str = "DesktopEffects";

static REGISTERED_AUMID: OnceLock<Option<&'static str>> = OnceLock::new();

/// Ensures the process AUMID and per-user registry metadata are configured, returning
/// `Some(WINDOWS_APP_USER_MODEL_ID)` when Windows Toast notifications can safely target it.
pub(crate) fn ensure_toast_aumid() -> Option<&'static str> {
    *REGISTERED_AUMID.get_or_init(|| {
        let _ = unsafe { SetCurrentProcessExplicitAppUserModelID(w!("DesktopEffects")) };
        match register_hkcu_aumid() {
            Ok(()) => Some(WINDOWS_APP_USER_MODEL_ID),
            Err(err) => {
                tracing::warn!(
                    ?err,
                    "Failed to register HKCU AppUserModelId for Windows Toast notifications"
                );
                None
            }
        }
    })
}

struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn register_hkcu_aumid() -> std::io::Result<()> {
    let mut key = HKEY::default();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            w!(r"Software\Classes\AppUserModelId\DesktopEffects"),
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
    };
    if status.0 != ERROR_SUCCESS.0 {
        return Err(std::io::Error::from_raw_os_error(status.0 as i32));
    }
    let key = RegKey(key);

    set_reg_sz(key.0, w!("DisplayName"), "DesktopEffects")?;
    let _ = set_reg_sz(key.0, w!("IconBackgroundColor"), "FF122244");
    if let Some(icon_path) = ensure_toast_icon_file() {
        let _ = set_reg_sz(key.0, w!("IconUri"), &icon_path.to_string_lossy());
    }
    Ok(())
}

fn set_reg_sz(key: HKEY, name: PCWSTR, value: &str) -> std::io::Result<()> {
    let data: Vec<u8> = value
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    let status = unsafe { RegSetValueExW(key, name, None, REG_SZ, Some(&data)) };
    if status.0 == ERROR_SUCCESS.0 {
        Ok(())
    } else {
        Err(std::io::Error::from_raw_os_error(status.0 as i32))
    }
}

fn ensure_toast_icon_file() -> Option<PathBuf> {
    let dirs = ProjectDirs::from("", "", "desktopeffects")?;
    let cache_dir = dirs.cache_dir();
    std::fs::create_dir_all(cache_dir).ok()?;
    let path = cache_dir.join("desktopeffects-toast-icon.png");
    if path.is_file() {
        return Some(path);
    }
    let rgba = generate_snowflake_rgba(64);
    let img = RgbaImage::from_raw(64, 64, rgba)?;
    img.save_with_format(&path, ImageFormat::Png).ok()?;
    Some(path)
}
