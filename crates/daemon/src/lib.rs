//! Ambylight daemon: JSON-lines API over a unix socket (Linux) / named pipe
//! (Windows). The daemon is the single source of truth for configuration and
//! active modes (see `docs/config.md`, `AGENTS.md` §4).
//!
//! The API server and config state came with stage B; screen capture with
//! stage D; mode/brightness routing through [`ambylight_core::state::ModeEngine`]
//! with stage E. Stage G wires the runtime together: a serial thread
//! ([`serial`]) owns the ESP32-C6 link (handshake, full state sync,
//! reconnect with backoff, `ButtonEvent` dispatch), a capture thread
//! ([`stream`]) samples ambilight strips at the configured fps, and
//! SIGHUP/the `reload` API request hot-reload the config on all threads.

use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;

pub mod capture;
pub mod capture_wayland;
pub mod link;
pub mod serial;
pub mod stream;

use ambylight_core::api::{Request, Response, API_VERSION};
use ambylight_core::capture::{CaptureError, ScreenSource};
use ambylight_core::state::{ModeEngine, Outgoing, StateError};
use ambylight_core::{config, modes, paths};
use ambylight_protocol::ButtonEvent;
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
    #[error("state error: {0}")]
    State(#[from] StateError),
    #[error("platform not supported: {0}")]
    Unsupported(String),
}

/// Daemon state: config plus bookkeeping.
pub struct Daemon {
    config: config::Config,
    config_path: PathBuf,
    started_at: Instant,
    source: Arc<Mutex<Box<dyn ScreenSource + Send>>>,
    engine: ModeEngine,
    link: Box<dyn link::Link>,
    /// Bridge connection state, updated by the serial thread.
    esp_status: Arc<Mutex<serial::EspStatus>>,
    /// Capture-thread command channel, set once [`Daemon::run`] spawns it.
    stream_tx: Option<Sender<stream::StreamCommand>>,
    /// Serial-thread command channel, set once [`Daemon::run`] spawns it.
    serial_commands: Option<Sender<serial::Command>>,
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
            source: Arc::new(Mutex::new(source)),
            engine: ModeEngine::new(),
            link: Box::new(link::NullLink),
            esp_status: Arc::new(Mutex::new(serial::EspStatus::default())),
            stream_tx: None,
            serial_commands: None,
        }
    }

    /// Replace the firmware link (tests and the future serial backend).
    pub fn with_link(mut self, link: Box<dyn link::Link>) -> Self {
        self.link = link;
        self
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
    ///
    /// Spawns the serial link and the capture stream threads; the calling
    /// thread serves the API, applies `ButtonEvent`s, and handles SIGHUP.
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

            // Runtime threads: ESP serial link and capture stream.
            let handle = serial::spawn(self.config.clone(), self.config.daemon.port.clone())?;
            self.stream_tx = Some(stream::spawn(
                Arc::clone(&self.source),
                handle.tx.clone(),
                self.config.clone(),
            )?);
            self.serial_commands = Some(handle.commands);
            self.esp_status = handle.status;
            self.link = Box::new(handle.link);
            serial::install_sighup();

            listener.set_nonblocking(true)?;
            loop {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if let Err(err) = self.serve_connection(stream) {
                            eprintln!("connection error: {err}");
                        }
                    }
                    Err(err)
                        if err.kind() == std::io::ErrorKind::WouldBlock
                            || err.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(err) => eprintln!("accept error: {err}"),
                }

                // SIGHUP: reload the config file and resync every thread.
                if serial::sighup_received() {
                    match self.reload_from_disk() {
                        Ok(()) => eprintln!("ambylight daemon: config reloaded"),
                        Err(err) => eprintln!("ambylight daemon: reload failed: {err}"),
                    }
                }

                // Bridge events: button presses go through the same state
                // machine as CLI commands; connection changes are logged.
                while let Ok(event) = handle.events.try_recv() {
                    match event {
                        serial::SerialEvent::Button(event) => {
                            if let Err(err) = self.apply_button(&event) {
                                eprintln!("ambylight daemon: button event failed: {err}");
                            }
                        }
                        serial::SerialEvent::Connected { port } => {
                            eprintln!("ambylight daemon: ESP connected ({port})")
                        }
                        serial::SerialEvent::Disconnected => {
                            eprintln!("ambylight daemon: ESP disconnected")
                        }
                    }
                }

                std::thread::sleep(Duration::from_millis(20));
            }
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
            Request::Status => {
                let esp = self.esp_status.lock().unwrap_or_else(|e| e.into_inner());
                Response::ok(serde_json::json!({
                    "api_version": API_VERSION,
                    "version": env!("CARGO_PKG_VERSION"),
                    "uptime_secs": self.started_at.elapsed().as_secs(),
                    "config_path": self.config_path.display().to_string(),
                    "fps": self.config.daemon.fps,
                    "strips": self.config.strips.len(),
                    "display": self.config.display.model,
                    "buttons": self.config.buttons.len(),
                    "esp": {
                        "connected": esp.connected,
                        "port": esp.port,
                    },
                }))
            }
            Request::Monitors => {
                let monitors = match self.source.lock() {
                    Ok(mut guard) => guard.list_monitors(),
                    Err(_) => Err(CaptureError::Failed("capture source poisoned".to_string())),
                };
                match monitors {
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
                }
            }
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
            Request::Reload => match self.reload_from_disk() {
                Ok(()) => Response::ok(serde_json::json!({"reloaded": true})),
                Err(err) => Response::error(err.to_string()),
            },
            Request::Subscribe => {
                Response::error("event subscriptions not implemented yet (stage E)")
            }
        }
    }

    /// Reload the config file from disk, validate it, and propagate the new
    /// state to the capture and serial threads (SIGHUP and `reload` API).
    fn reload_from_disk(&mut self) -> Result<(), DaemonError> {
        let mut config = config::load(&self.config_path)?;
        config.validate()?;
        self.config = config.clone();
        self.notify_capture(&config);
        self.resync_esp(&config);
        Ok(())
    }

    /// Push a config snapshot to the capture thread (mode/geometry targets).
    fn notify_capture(&mut self, config: &config::Config) {
        if let Some(tx) = &self.stream_tx {
            let _ = tx.send(stream::StreamCommand::Config(config.clone()));
        }
    }

    /// Ask the serial thread to re-push the full state (config reload).
    fn resync_esp(&mut self, config: &config::Config) {
        if let Some(tx) = &self.serial_commands {
            let _ = tx.send(serial::Command::Resync(config.clone()));
        }
    }

    fn set_mode(&mut self, strip: Option<u8>, mode: &str, params: &[(String, String)]) -> Response {
        let color = params
            .iter()
            .find(|(key, _)| key == "color")
            .map(|(_, value)| value.as_str());
        self.apply(|engine, config| engine.set_mode(config, strip, mode, color))
    }

    fn set_brightness(&mut self, strip: Option<u8>, brightness: u8) -> Response {
        self.apply(|engine, config| engine.set_brightness(config, strip, brightness))
    }

    /// Apply a button event from the firmware (see `docs/protocol-v2.md`).
    ///
    /// The serial link (stage F) calls this when a `ButtonEvent` arrives; the
    /// daemon adopts the action the ESP already applied locally and persists
    /// the resulting state. Works offline: without a link the state still
    /// updates and persists.
    pub fn apply_button(&mut self, event: &ButtonEvent) -> Result<usize, DaemonError> {
        self.apply_state(|engine, config| engine.button(config, event))
    }

    /// Shared apply path: run the state machine, persist on success, send the
    /// produced messages, roll the config back when persistence fails.
    fn apply(
        &mut self,
        op: impl FnOnce(&mut ModeEngine, &mut config::Config) -> Result<Vec<Outgoing>, StateError>,
    ) -> Response {
        match self.apply_state(op) {
            Ok(applied) => Response::ok(serde_json::json!({"applied": applied})),
            Err(err) => Response::error(err.to_string()),
        }
    }

    fn apply_state(
        &mut self,
        op: impl FnOnce(&mut ModeEngine, &mut config::Config) -> Result<Vec<Outgoing>, StateError>,
    ) -> Result<usize, DaemonError> {
        let before = self.config.clone();
        let outgoing = match op(&mut self.engine, &mut self.config) {
            Ok(outgoing) => outgoing,
            Err(err) => {
                // Partial application: restore the pre-op config.
                self.config = before;
                return Err(err.into());
            }
        };
        if let Err(err) = self.persist() {
            self.config = before;
            return Err(err);
        }
        self.send_all(&outgoing);
        // The capture thread samples by mode/geometry: a mode change to or
        // from ambilight retargets its pipeline.
        let config = self.config.clone();
        self.notify_capture(&config);
        Ok(outgoing.len())
    }

    /// Push produced messages through the link; failures are logged, the
    /// state (and its persistence) already succeeded.
    fn send_all(&mut self, outgoing: &[Outgoing]) {
        for item in outgoing {
            if let Err(err) = self.link.send(&item.message) {
                eprintln!("ambylight daemon: link send failed: {err}");
            }
        }
    }

    /// Validate and atomically persist the in-memory config.
    fn persist(&self) -> Result<(), DaemonError> {
        config::save(&self.config_path, &self.config)?;
        Ok(())
    }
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
    fn set_mode_static_defaults_color_and_persists() {
        let dir = std::env::temp_dir().join("ambylight-test-mode");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut daemon = test_daemon(&dir);
        // `static` without a color: the stored/default colour is used.
        let response = daemon.handle(Request::SetMode {
            strip: None,
            mode: "static".to_string(),
            params: vec![],
        });
        assert!(response.ok, "{:?}", response.error);
        // Persisted to disk with the default colour.
        let reloaded = Daemon::load(Some(&dir.join("config.toml"))).unwrap();
        assert_eq!(reloaded.config.strips[0].mode.as_deref(), Some("static"));
        assert_eq!(
            reloaded.config.strips[0]
                .mode_params
                .as_ref()
                .unwrap()
                .get("color")
                .unwrap(),
            "#ffffff"
        );
        // Invalid colour is rejected and leaves the state untouched.
        let response = daemon.handle(Request::SetMode {
            strip: None,
            mode: "static".to_string(),
            params: vec![("color".to_string(), "#gg0000".to_string())],
        });
        assert!(!response.ok);
        assert_eq!(daemon.config.strips[0].mode.as_deref(), Some("static"));
    }

    #[test]
    fn repeated_set_mode_is_noop() {
        let dir = std::env::temp_dir().join("ambylight-test-noop");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut daemon = test_daemon(&dir);
        // Default mode is already ambilight.
        let response = daemon.handle(Request::SetMode {
            strip: None,
            mode: "ambilight".to_string(),
            params: vec![],
        });
        assert!(response.ok);
        assert_eq!(response.data.unwrap()["applied"], 0);
        let response = daemon.handle(Request::SetMode {
            strip: None,
            mode: "off".to_string(),
            params: vec![],
        });
        assert!(response.ok);
        assert_eq!(response.data.unwrap()["applied"], 1);
        // Same mode again: idempotent no-op.
        let response = daemon.handle(Request::SetMode {
            strip: None,
            mode: "off".to_string(),
            params: vec![],
        });
        assert!(response.ok);
        assert_eq!(response.data.unwrap()["applied"], 0);
    }

    #[test]
    fn cli_and_button_give_same_state() {
        use ambylight_protocol::{action, ALL_STRIPS};
        let dir_a = std::env::temp_dir().join("ambylight-test-equivalence-a");
        let dir_b = std::env::temp_dir().join("ambylight-test-equivalence-b");
        for dir in [&dir_a, &dir_b] {
            let _ = std::fs::remove_dir_all(dir);
            std::fs::create_dir_all(dir).unwrap();
        }
        let mut daemon_a = test_daemon(&dir_a);
        let mut daemon_b = test_daemon(&dir_b);
        // Both daemons carry the same button configuration; only daemon_b
        // triggers it via a button event.
        let button = config::ButtonConfig {
            gpio: 5,
            action: "mode:static".to_string(),
            debounce_ms: 30,
            strip: None,
        };
        daemon_a.config.buttons.push(button.clone());
        daemon_b.config.buttons.push(button);

        let response = daemon_a.handle(Request::SetMode {
            strip: None,
            mode: "static".to_string(),
            params: vec![],
        });
        assert!(response.ok, "{:?}", response.error);
        // Offline (no link): the state still updates and persists.
        daemon_b
            .apply_button(&ButtonEvent {
                button_id: 0,
                action_id: action::MODE,
                strip_id: ALL_STRIPS,
            })
            .unwrap();

        assert_eq!(daemon_a.config, daemon_b.config);
        let a = config::load(&dir_a.join("config.toml")).unwrap();
        let b = config::load(&dir_b.join("config.toml")).unwrap();
        assert_eq!(a, b);
        assert_eq!(b.strips[0].mode.as_deref(), Some("static"));
    }

    #[test]
    fn mode_survives_restart() {
        let dir = std::env::temp_dir().join("ambylight-test-restart");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut daemon = test_daemon(&dir);
        daemon.handle(Request::SetMode {
            strip: None,
            mode: "static".to_string(),
            params: vec![("color".to_string(), "#ff8800".to_string())],
        });
        // A fresh daemon (new process) reads the persisted state.
        let reloaded = Daemon::load(Some(&dir.join("config.toml"))).unwrap();
        assert_eq!(reloaded.config.strips[0].mode.as_deref(), Some("static"));
        assert_eq!(
            reloaded.config.strips[0]
                .mode_params
                .as_ref()
                .unwrap()
                .get("color")
                .unwrap(),
            "#ff8800"
        );
    }

    struct RecordingLink(std::sync::Arc<std::sync::Mutex<Vec<ambylight_protocol::Message>>>);

    impl link::Link for RecordingLink {
        fn send(&mut self, message: &ambylight_protocol::Message) -> Result<(), link::LinkError> {
            self.0.lock().unwrap().push(*message);
            Ok(())
        }
    }

    #[test]
    fn link_receives_mode_and_brightness_messages() {
        use ambylight_protocol::Message;
        let dir = std::env::temp_dir().join("ambylight-test-link");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut daemon =
            test_daemon(&dir).with_link(Box::new(RecordingLink(std::sync::Arc::clone(&sent))));
        daemon.handle(Request::SetMode {
            strip: None,
            mode: "off".to_string(),
            params: vec![],
        });
        daemon.handle(Request::SetBrightness {
            strip: None,
            brightness: 50,
        });
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 2);
        assert!(matches!(sent[0], Message::SetMode(_)));
        assert_eq!(
            sent[1],
            Message::SetBrightness {
                strip_id: 0,
                brightness: 50
            }
        );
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
