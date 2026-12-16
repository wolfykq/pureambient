//! Platform-specific config file location.
//!
//! Linux: `$XDG_CONFIG_HOME/ambylight/config.toml` (fallback `~/.config/...`).
//! Windows: `config.toml` next to the executable; if that directory is not
//! writable, fall back to `%APPDATA%\ambylight\config.toml` (see
//! [`config_path_fallback`] and `save`).

use std::path::PathBuf;

/// Primary config file location.
pub fn config_path() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let candidate = dir.join("config.toml");
                if is_writable_dir(dir) {
                    return candidate;
                }
            }
        }
        config_path_fallback()
    }
    #[cfg(not(windows))]
    {
        project_dirs().config_dir().join("config.toml")
    }
}

/// Daemon API socket path: `$XDG_RUNTIME_DIR/ambylight/api.sock` on Linux,
/// a named pipe `\\.\pipe\ambylight` on Windows.
pub fn socket_path() -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(r"\\.\pipe\ambylight")
    }
    #[cfg(not(windows))]
    {
        let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        runtime_dir.join("ambylight").join("api.sock")
    }
}

/// Fallback config file location (`%APPDATA%\ambylight` on Windows, XDG
/// otherwise — same as the primary path there).
pub fn config_path_fallback() -> PathBuf {
    project_dirs().data_dir().join("config.toml")
}

fn project_dirs() -> directories::ProjectDirs {
    directories::ProjectDirs::from("", "", "ambylight")
        .expect("failed to resolve platform config directory")
}

#[cfg(windows)]
fn is_writable_dir(dir: &std::path::Path) -> bool {
    // Cheap check: directory exists and the process can create a temp file in it.
    let probe = dir.join(".ambylight-write-probe");
    match std::fs::File::create(&probe) {
        Ok(mut file) => {
            let _ = std::fs::remove_file(&probe);
            let _ = std::io::Write::flush(&mut file);
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_path_is_absolute_and_named() {
        let path = config_path();
        assert!(path.is_absolute(), "{path:?}");
        assert_eq!(path.file_name().unwrap().to_string_lossy(), "config.toml");
    }

    #[cfg(not(windows))]
    #[test]
    fn linux_path_uses_xdg_config() {
        std::env::set_var("XDG_CONFIG_HOME", "/tmp/opencode/xdg-test");
        let path = config_path();
        assert_eq!(
            path,
            std::path::PathBuf::from("/tmp/opencode/xdg-test/ambylight/config.toml")
        );
        std::env::remove_var("XDG_CONFIG_HOME");
    }
}
