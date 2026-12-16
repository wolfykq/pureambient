//! Ambylight daemon: JSON-lines API over a unix socket (Linux) / named pipe
//! (Windows). The daemon is the single source of truth for configuration and
//! active modes (see `docs/config.md`, `AGENTS.md` §4).
//!
//! Stage B provides the API server and config state; capture, serial link and
//! the full state machine arrive in stages D/E.

use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub mod capture;
pub mod capture_wayland;

use ambylight_core::api::{Request, Response, API_VERSION};
use ambylight_core::capture::{CaptureError, ScreenSource};
use ambylight_core::{config, modes, paths};
use thiserror::Error;

/// Daemon-level failures.
#[derive(Debug, Error)]
pub enum DaemonError {
    #[error("config error: {0}")]
    Config(#[from] config::ConfigError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("capture error: {0}")]
    Capture(#[from] CaptureError),
    #[error("platform not supported: {0}")]
    Unsupported(String),
}

/// Daemon state: config plus bookkeeping.
pub struct Daemon {
    config: config::Config,
    config_path: PathBuf,
    started_at: Instant,
    source: Box<dyn ScreenSource + Send>,
}

impl Daemon {
    /// Build from an already-validated config and a capture source.
    pub fn new(
        config: config::Config,
        config_path: PathBuf,
        source: Box<dyn ScreenSource + Send>,
    ) -> Self {
        Self {
            config,
            config_path,
            started_at: Instant::now(),
            source,
        }
    }

    /// Load config from an explicit path or the platform default; a missing
    /// file yields defaults, a v1 file is migrated with a backup.
    pub fn load(config_path: Option<&Path>) -> Result<Self, DaemonError> {
        let path = match config_path {
            Some(path) => path.to_path_buf(),
            None => paths::config_path(),
        };
        let config = config::load(&path)?;
        let mut config = config;
        // Defaults for a missing/empty file: fill in the one default strip.
        config.validate()?;
        let source = capture::default_source()?;
        Ok(Self::new(config, path, source))
    }

    /// Path of the active config file.
    pub fn config_path(&self) -> &Path {
        &self.config_path
    }

    /// Serve one connection: read a single JSON request line, write one
    /// response line.
    pub fn serve_connection(&mut self, mut stream: impl Read + Write) -> Result<(), DaemonError> {
        let response = {
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line)?;
            match serde_json::from_str::<Request>(line.trim()) {
                Ok(request) => self.handle(request),
                Err(err) => Response::error(format!("invalid request: {err}")),
            }
        };
        let mut writer = BufWriter::new(&mut stream);
        serde_json::to_writer(&mut writer, &response)?;
        writer.write_all(b"\n")?;
        writer.flush()?;
        Ok(())
    }

    /// Bind the API socket and serve connections until the process exits.
    pub fn run(mut self) -> Result<(), DaemonError> {
        let socket = paths::socket_path();
        if let Some(parent) = socket.parent() {
            std::fs::create_dir_all(parent)?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::remove_file(&socket);
            let listener = std::os::unix::net::UnixListener::bind(&socket)?;
            let mut perms = std::fs::metadata(&socket)?.permissions();
            perms.set_mode(0o600);
            std::fs::set_permissions(&socket, perms)?;
            eprintln!(
                "ambylight daemon v{} listening on {}",
                env!("CARGO_PKG_VERSION"),
                socket.display()
            );
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        if let Err(err) = self.serve_connection(stream) {
                            eprintln!("connection error: {err}");
                        }
                    }
                    Err(err) => eprintln!("accept error: {err}"),
                }
            }
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let _ = socket;
            Err(DaemonError::Unsupported(
                "named pipe API not implemented yet".to_string(),
            ))
        }
    }

    /// Handle one API request.
    fn handle(&mut self, request: Request) -> Response {
        match request {
            Request::Status => Response::ok(serde_json::json!({
                "api_version": API_VERSION,
                "version": env!("CARGO_PKG_VERSION"),
                "uptime_secs": self.started_at.elapsed().as_secs(),
                "config_path": self.config_path.display().to_string(),
                "fps": self.config.daemon.fps,
                "strips": self.config.strips.len(),
                "display": self.config.display.model,
                "buttons": self.config.buttons.len(),
            })),
            Request::Monitors => match self.source.list_monitors() {
                Ok(monitors) => Response::ok(serde_json::Value::Array(
                    monitors
                        .iter()
                        .map(|monitor| {
                            serde_json::json!({
                                "name": monitor.name,
                                "width": monitor.width,
                                "height": monitor.height,
                                "x": monitor.x,
                                "y": monitor.y,
                                "primary": monitor.primary,
                            })
                        })
                        .collect(),
                )),
                Err(err) => Response::error(err.to_string()),
            },
            Request::Strips => match serde_json::to_value(&self.config.strips) {
                Ok(value) => Response::ok(value),
                Err(err) => Response::error(format!("serialization failed: {err}")),
            },
            Request::Modes => {
                let list: Vec<_> = modes::MODES
                    .iter()
                    .map(|m| serde_json::json!({"id": m.id, "name": m.name}))
                    .collect();
                Response::ok(serde_json::Value::Array(list))
            }
            Request::Display => match serde_json::to_value(&self.config.display) {
                Ok(value) => Response::ok(value),
                Err(err) => Response::error(format!("serialization failed: {err}")),
            },
            Request::Buttons => match serde_json::to_value(&self.config.buttons) {
                Ok(value) => Response::ok(value),
                Err(err) => Response::error(format!("serialization failed: {err}")),
            },
            Request::SetMode {
                strip,
                mode,
                params,
            } => self.set_mode(strip, &mode, &params),
            Request::SetBrightness { strip, brightness } => self.set_brightness(strip, brightness),
            Request::Reload => match config::load(&self.config_path) {
                Ok(config) => {
                    self.config = config;
                    Response::ok(serde_json::json!({"reloaded": true}))
                }
                Err(err) => Response::error(err.to_string()),
            },
            Request::Subscribe => {
                Response::error("event subscriptions not implemented yet (stage E)")
            }
        }
    }

    fn set_mode(&mut self, strip: Option<u8>, mode: &str, params: &[(String, String)]) -> Response {
        let Some(mode_def) = modes::mode_by_name(mode) else {
            return Response::error(format!("unknown mode '{mode}'"));
        };
        if mode_def.name == "static" {
            match params.iter().find(|(k, _)| k == "color") {
                Some((_, color)) if is_hex_color(color) => {}
                _ => return Response::error("mode 'static' requires a color parameter (#RRGGBB)"),
            }
        }
        let mut applied = 0;
        for (idx, strip_cfg) in self.config.strips.iter_mut().enumerate() {
            let id = strip_cfg.id.unwrap_or(idx as u8);
            if strip.is_some_and(|target| target != id) {
                continue;
            }
            strip_cfg.mode = Some(mode_def.name.to_string());
            if mode_def.name == "static" {
                let color = params
                    .iter()
                    .find(|(k, _)| k == "color")
                    .map(|(_, v)| v)
                    .cloned()
                    .unwrap_or_default();
                strip_cfg.mode_params = Some(std::collections::BTreeMap::from([(
                    "color".to_string(),
                    color,
                )]));
            }
            applied += 1;
        }
        if applied == 0 {
            return Response::error("no strips matched");
        }
        match self.persist() {
            Ok(()) => Response::ok(serde_json::json!({"applied": applied, "mode": mode})),
            Err(err) => Response::error(err.to_string()),
        }
    }

    fn set_brightness(&mut self, strip: Option<u8>, brightness: u8) -> Response {
        if brightness > 100 {
            return Response::error("brightness must be 0..=100");
        }
        let mut applied = 0;
        for (idx, strip_cfg) in self.config.strips.iter_mut().enumerate() {
            let id = strip_cfg.id.unwrap_or(idx as u8);
            if strip.is_some_and(|target| target != id) {
                continue;
            }
            strip_cfg.brightness = Some(brightness);
            applied += 1;
        }
        if applied == 0 {
            return Response::error("no strips matched");
        }
        match self.persist() {
            Ok(()) => {
                Response::ok(serde_json::json!({"applied": applied, "brightness": brightness}))
            }
            Err(err) => Response::error(err.to_string()),
        }
    }

    /// Validate and atomically persist the in-memory config.
    fn persist(&self) -> Result<(), DaemonError> {
        config::save(&self.config_path, &self.config)?;
        Ok(())
    }
}

/// `#RGB` or `#RRGGBB` check.
fn is_hex_color(value: &str) -> bool {
    let hex = value.strip_prefix('#').unwrap_or(value);
    (hex.len() == 3 || hex.len() == 6) && hex.chars().all(|c| c.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_daemon(dir: &Path) -> Daemon {
        let path = dir.join("config.toml");
        let mut config = config::Config::default();
        // Mirror Daemon::load: defaults fill in one strip on validation.
        config.validate().unwrap();
        Daemon::new(config, path, Box::new(capture::MockSource::new()))
    }

    #[test]
    fn monitors_lists_source_monitors() {
        let dir = std::env::temp_dir().join("ambylight-test-monitors");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut daemon = test_daemon(&dir);
        let response = daemon.handle(Request::Monitors);
        assert!(response.ok, "{:?}", response.error);
        let list = response.data.unwrap().as_array().cloned().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0]["name"], "MOCK-1");
        assert_eq!(list[0]["width"], 640);
        assert_eq!(list[0]["primary"], true);
        assert_eq!(list[1]["name"], "MOCK-2");
    }

    #[test]
    fn status_reports_defaults() {
        let dir = std::env::temp_dir().join("ambylight-test-status");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut daemon = test_daemon(&dir);
        let response = daemon.handle(Request::Status);
        assert!(response.ok);
        let data = response.data.unwrap();
        assert_eq!(data["api_version"], API_VERSION);
        assert_eq!(data["strips"], 1);
        assert_eq!(data["display"], "none");
    }

    #[test]
    fn set_mode_static_requires_color() {
        let dir = std::env::temp_dir().join("ambylight-test-mode");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut daemon = test_daemon(&dir);
        let response = daemon.handle(Request::SetMode {
            strip: None,
            mode: "static".to_string(),
            params: vec![],
        });
        assert!(!response.ok);
        let response = daemon.handle(Request::SetMode {
            strip: None,
            mode: "static".to_string(),
            params: vec![("color".to_string(), "#ff8800".to_string())],
        });
        assert!(response.ok, "{:?}", response.error);
        // Persisted to disk.
        let reloaded = Daemon::load(Some(&dir.join("config.toml"))).unwrap();
        assert_eq!(reloaded.config.strips[0].mode.as_deref(), Some("static"));
    }

    #[test]
    fn set_mode_unknown_rejected() {
        let dir = std::env::temp_dir().join("ambylight-test-unknown");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut daemon = test_daemon(&dir);
        let response = daemon.handle(Request::SetMode {
            strip: None,
            mode: "bogus".to_string(),
            params: vec![],
        });
        assert!(!response.ok);
    }

    #[test]
    fn set_brightness_clamped_and_persisted() {
        let dir = std::env::temp_dir().join("ambylight-test-bright");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut daemon = test_daemon(&dir);
        let response = daemon.handle(Request::SetBrightness {
            strip: None,
            brightness: 101,
        });
        assert!(!response.ok);
        let response = daemon.handle(Request::SetBrightness {
            strip: None,
            brightness: 42,
        });
        assert!(response.ok);
        let reloaded = Daemon::load(Some(&dir.join("config.toml"))).unwrap();
        assert_eq!(reloaded.config.strips[0].brightness, Some(42));
    }

    #[cfg(unix)]
    #[test]
    fn socket_roundtrip() {
        use std::os::unix::net::UnixStream;
        let dir = std::env::temp_dir().join("ambylight-test-socket");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("api.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let mut daemon = Daemon::new(
            config::Config::default(),
            dir.join("config.toml"),
            Box::new(capture::MockSource::new()),
        );
        daemon.config.validate().unwrap();

        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            daemon.serve_connection(stream).unwrap();
        });

        let mut client = UnixStream::connect(&socket).unwrap();
        client.write_all(b"{\"status\":null}\n").unwrap();
        let mut reader = BufReader::new(&mut client);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let response: Response = serde_json::from_str(&line).unwrap();
        assert!(response.ok, "{:?}", response.error);
        handle.join().unwrap();
    }
}
