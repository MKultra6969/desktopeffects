//! XDG autostart entry management for launching the daemon at desktop login.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const ENTRY_NAME: &str = "desktopeffects.desktop";

const HIDDEN_OVERRIDE: &str = "[Desktop Entry]\n\
Type=Application\n\
Name=DesktopEffects\n\
Hidden=true\n\
X-GNOME-Autostart-enabled=false\n";

/// Whether the daemon is launched at login, either by a user entry or a system-wide one.
pub fn is_enabled() -> bool {
    if let Some(path) = user_entry_path()
        && let Ok(text) = fs::read_to_string(&path)
    {
        return !entry_disabled(&text);
    }
    system_entry_paths().iter().any(|path| path.is_file())
}

/// Enables or disables login autostart by writing or removing the user's XDG entry.
pub fn set_enabled(enabled: bool) -> io::Result<()> {
    let Some(path) = user_entry_path() else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "cannot resolve the user config directory",
        ));
    };
    let system_exists = system_entry_paths().iter().any(|path| path.is_file());

    if enabled {
        // Keep a custom user entry, but drop our own hidden override over a system-wide entry.
        if system_exists
            && path.is_file()
            && !fs::read_to_string(&path)
                .map(|text| entry_disabled(&text))
                .unwrap_or(false)
        {
            return Ok(());
        }
        if system_exists {
            return remove_if_exists(&path);
        }
        return write_entry(&path, &entry_contents());
    }

    if system_exists {
        write_entry(&path, HIDDEN_OVERRIDE)
    } else {
        remove_if_exists(&path)
    }
}

fn user_entry_path() -> Option<PathBuf> {
    config_home().map(|dir| dir.join("autostart").join(ENTRY_NAME))
}

fn system_entry_paths() -> Vec<PathBuf> {
    let dirs = std::env::var_os("XDG_CONFIG_DIRS")
        .filter(|value| !value.is_empty())
        .map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
        .unwrap_or_else(|| vec![PathBuf::from("/etc/xdg")]);
    dirs.into_iter()
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("autostart").join(ENTRY_NAME))
        .collect()
}

fn config_home() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
}

fn entry_disabled(text: &str) -> bool {
    text.lines().map(str::trim).any(|line| {
        line.eq_ignore_ascii_case("Hidden=true")
            || line.eq_ignore_ascii_case("X-GNOME-Autostart-enabled=false")
    })
}

fn entry_contents() -> String {
    let exec = std::env::current_exe()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "desktopeffects".to_string());
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=DesktopEffects\n\
         Comment=Start the DesktopEffects overlay on login\n\
         Exec={}\n\
         Icon=desktopeffects\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n",
        quote_exec(&exec)
    )
}

fn quote_exec(path: &str) -> String {
    if path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+:@".contains(c))
    {
        return path.to_string();
    }
    let escaped = path
        .replace('%', "%%")
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "\\$")
        .replace('`', "\\`");
    format!("\"{escaped}\"")
}

fn write_entry(path: &Path, body: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, body)
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_hidden_and_gnome_disabled_entries() {
        assert!(entry_disabled("[Desktop Entry]\nHidden=true\n"));
        assert!(entry_disabled(
            "[Desktop Entry]\nX-GNOME-Autostart-enabled=false\n"
        ));
        assert!(!entry_disabled("[Desktop Entry]\nHidden=false\n"));
        assert!(!entry_disabled(
            "[Desktop Entry]\nX-GNOME-Autostart-enabled=true\n"
        ));
    }

    #[test]
    fn quotes_exec_paths_with_spaces() {
        assert_eq!(
            quote_exec("/usr/bin/desktopeffects"),
            "/usr/bin/desktopeffects"
        );
        assert_eq!(
            quote_exec("/opt/My App/desktopeffects"),
            "\"/opt/My App/desktopeffects\""
        );
    }
}
