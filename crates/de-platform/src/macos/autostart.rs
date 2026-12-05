//! macOS login autostart via `~/Library/LaunchAgents/org.desktopeffects.daemon.plist`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// `launchd` label for the per-user DesktopEffects LaunchAgent.
pub const LAUNCH_AGENT_LABEL: &str = "org.desktopeffects.daemon";

/// Returns `<home>/Library/LaunchAgents/org.desktopeffects.daemon.plist`.
pub fn launch_agent_plist_path(home: &Path) -> PathBuf {
    home.join("Library")
        .join("LaunchAgents")
        .join(format!("{LAUNCH_AGENT_LABEL}.plist"))
}

/// Escapes XML special characters (`&`, `<`, `>`, `"`, `'`) for safe embedding in a `.plist`.
pub fn xml_escape(input: &str) -> String {
    let mut escaped = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// Renders an Apple Property List XML 1.0 LaunchAgent descriptor for `exe_path`.
pub fn render_launch_agent_plist(exe_path: &Path) -> String {
    let label = xml_escape(LAUNCH_AGENT_LABEL);
    let exe = xml_escape(&exe_path.to_string_lossy());
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>Label</key>\n\
         \t<string>{label}</string>\n\
         \t<key>ProgramArguments</key>\n\
         \t<array>\n\
         \t\t<string>{exe}</string>\n\
         \t</array>\n\
         \t<key>RunAtLoad</key>\n\
         \t<true/>\n\
         \t<key>KeepAlive</key>\n\
         \t<false/>\n\
         \t<key>ProcessType</key>\n\
         \t<string>Interactive</string>\n\
         </dict>\n\
         </plist>\n"
    )
}

/// Whether the per-user LaunchAgent `.plist` currently exists.
pub fn is_enabled() -> bool {
    default_plist_path().is_some_and(|path| is_enabled_at(&path))
}

/// Enables or disables login autostart by atomically writing or removing the LaunchAgent `.plist`.
pub fn set_enabled(enabled: bool) -> io::Result<()> {
    let Some(plist_path) = default_plist_path() else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "cannot resolve the user home directory",
        ));
    };

    if enabled {
        let exe = std::env::current_exe()?;
        let exe = fs::canonicalize(&exe).unwrap_or(exe);
        set_enabled_at(&plist_path, &exe, true)
    } else {
        set_enabled_at(&plist_path, Path::new(""), false)
    }
}

fn default_plist_path() -> Option<PathBuf> {
    directories::BaseDirs::new()
        .map(|dirs| dirs.home_dir().to_path_buf())
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        })
        .map(|home| launch_agent_plist_path(&home))
}

fn is_enabled_at(plist_path: &Path) -> bool {
    plist_path.is_file()
}

fn set_enabled_at(plist_path: &Path, exe_path: &Path, enabled: bool) -> io::Result<()> {
    if enabled {
        if let Some(parent) = plist_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = render_launch_agent_plist(exe_path);
        let tmp_path = temp_plist_path(plist_path);
        fs::write(&tmp_path, body)?;
        if let Err(err) = fs::rename(&tmp_path, plist_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        Ok(())
    } else {
        match fs::remove_file(plist_path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        }
    }
}

fn temp_plist_path(plist_path: &Path) -> PathBuf {
    let mut os = plist_path.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    fn unique_temp_dir(name: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "de-platform-macos-autostart-{name}-{}-{id}",
            std::process::id()
        ))
    }

    #[test]
    fn launch_agent_plist_path_formats_expected_location() {
        let path = launch_agent_plist_path(Path::new("/Users/alice"));
        assert_eq!(
            path,
            PathBuf::from("/Users/alice/Library/LaunchAgents/org.desktopeffects.daemon.plist")
        );
    }

    #[test]
    fn xml_escape_escapes_all_xml_special_characters() {
        assert_eq!(
            xml_escape("/Applications/DesktopEffects"),
            "/Applications/DesktopEffects"
        );
        assert_eq!(
            xml_escape("A & B <C> \"D\" 'E'"),
            "A &amp; B &lt;C&gt; &quot;D&quot; &apos;E&apos;"
        );
    }

    #[test]
    fn render_launch_agent_plist_contains_required_keys_and_escapes_path() {
        let exe = Path::new(
            "/Applications/Snow & <Rain> \"O'Brien\"/DesktopEffects.app/Contents/MacOS/desktopeffects",
        );
        let plist = render_launch_agent_plist(exe);

        assert!(plist.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"));
        assert!(plist.contains("<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\""));
        assert!(plist.contains("<plist version=\"1.0\">"));
        assert!(plist.contains("<key>Label</key>\n\t<string>org.desktopeffects.daemon</string>"));
        assert!(plist.contains("<key>ProgramArguments</key>\n\t<array>\n\t\t<string>/Applications/Snow &amp; &lt;Rain&gt; &quot;O&apos;Brien&quot;/DesktopEffects.app/Contents/MacOS/desktopeffects</string>\n\t</array>"));
        assert!(plist.contains("<key>RunAtLoad</key>\n\t<true/>"));
        assert!(plist.contains("<key>KeepAlive</key>\n\t<false/>"));
        assert!(plist.contains("<key>ProcessType</key>\n\t<string>Interactive</string>"));
        assert!(plist.ends_with("</dict>\n</plist>\n"));
    }

    #[test]
    fn set_enabled_at_and_is_enabled_at_round_trip() {
        let root = unique_temp_dir("roundtrip");
        let _ = fs::remove_dir_all(&root);
        let plist_path = launch_agent_plist_path(&root);
        let exe = Path::new("/Applications/DesktopEffects.app/Contents/MacOS/desktopeffects");

        assert!(!is_enabled_at(&plist_path));

        set_enabled_at(&plist_path, exe, true).expect("enable should succeed");
        assert!(is_enabled_at(&plist_path));
        assert!(!temp_plist_path(&plist_path).exists());

        let contents = fs::read_to_string(&plist_path).expect("plist should be readable");
        assert!(contents.contains(exe.to_str().unwrap()));
        assert!(contents.contains("<key>RunAtLoad</key>"));

        set_enabled_at(&plist_path, exe, false).expect("disable should succeed");
        assert!(!is_enabled_at(&plist_path));
        assert!(!plist_path.exists());

        set_enabled_at(&plist_path, exe, false).expect("second disable should be idempotent");
        assert!(!is_enabled_at(&plist_path));

        let _ = fs::remove_dir_all(&root);
    }
}
