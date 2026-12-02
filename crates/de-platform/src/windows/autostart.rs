//! Windows login autostart via the per-user `Run` registry key.

use std::io;

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SAM_FLAGS, REG_SZ, RegCloseKey,
    RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::w;

/// Whether the daemon is registered in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
pub fn is_enabled() -> bool {
    let Ok(key) = open_run_key(KEY_QUERY_VALUE) else {
        return false;
    };
    let status = unsafe { RegQueryValueExW(key.0, w!("DesktopEffects"), None, None, None, None) };
    status.0 == ERROR_SUCCESS.0
}

/// Enables or disables login autostart by writing or removing the `DesktopEffects` Run value.
pub fn set_enabled(enabled: bool) -> io::Result<()> {
    let key = open_run_key(KEY_SET_VALUE)?;
    if enabled {
        let exe = std::env::current_exe()?;
        let command = format!("\"{}\"", exe.display());
        let data = wide_bytes(&command);
        let status =
            unsafe { RegSetValueExW(key.0, w!("DesktopEffects"), None, REG_SZ, Some(&data)) };
        if status.0 == ERROR_SUCCESS.0 {
            Ok(())
        } else {
            Err(io_error(status))
        }
    } else {
        let status = unsafe { RegDeleteValueW(key.0, w!("DesktopEffects")) };
        if status.0 == ERROR_SUCCESS.0 || status.0 == ERROR_FILE_NOT_FOUND.0 {
            Ok(())
        } else {
            Err(io_error(status))
        }
    }
}

struct RunKey(HKEY);

impl Drop for RunKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn open_run_key(access: REG_SAM_FLAGS) -> io::Result<RunKey> {
    let mut key = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Run"),
            None,
            access,
            &mut key,
        )
    };
    if status.0 == ERROR_SUCCESS.0 {
        Ok(RunKey(key))
    } else {
        Err(io_error(status))
    }
}

fn wide_bytes(value: &str) -> Vec<u8> {
    value
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn io_error(status: WIN32_ERROR) -> io::Error {
    io::Error::from_raw_os_error(status.0 as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_bytes_are_null_terminated_utf16() {
        assert_eq!(wide_bytes("A"), vec![0x41, 0x00, 0x00, 0x00]);
    }
}
