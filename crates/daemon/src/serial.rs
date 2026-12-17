//! ESP32-C6 serial link: port auto-detection, handshake, state sync and
//! exponential-backoff reconnect.
//!
//! One thread owns the serial port. It answers the firmware `Hello` with
//! [`ambylight_core::sync::hello_ack`], then pushes the full host state
//! ([`ambylight_core::sync::esp_sync`]); every later control message arrives
//! through [`EspLink`]'s bounded TX queue and is written by this thread.
//! `ButtonEvent`s are forwarded to the daemon main loop over [`SerialEvent`].
//! On any I/O failure the port is dropped and re-opened with backoff; each
//! successful connect re-syncs the whole state, so messages dropped while the
//! bridge was offline are restored.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ambylight_core::config::Config;
use ambylight_core::sync;
use ambylight_protocol::{encode_message, ButtonEvent, Message, StreamDecoder, MAX_FRAME_LEN};
use crossbeam_channel::{bounded, Receiver, Sender};
use serialport::{SerialPort, SerialPortType};

use crate::link::{Link, LinkError};

/// ESP32-C6 USB Serial/JTAG identifiers (ESP-IDF default CDC).
const ESP32_C6_VID: u16 = 0x303A;
const ESP32_C6_PID: u16 = 0x1001;
/// CDC devices ignore the baud rate, but the builder requires one.
const BAUD_RATE: u32 = 115_200;
/// How long a blocking port read waits before returning `TimedOut`.
const READ_POLL: Duration = Duration::from_millis(40);
/// Bounded queue of outgoing messages; frames are dropped when full.
const TX_QUEUE: usize = 16;
/// Reconnect backoff bounds.
const BACKOFF_MIN: Duration = Duration::from_millis(500);
const BACKOFF_MAX: Duration = Duration::from_millis(30_000);
/// Sleep granularity while waiting for the next reconnect attempt.
const BACKOFF_STEP: Duration = Duration::from_millis(100);

/// Commands from the API thread into the serial thread.
pub enum Command {
    /// The configuration changed; re-push the full state to the bridge.
    Resync(Config),
}

/// Events from the serial thread back to the daemon main loop.
pub enum SerialEvent {
    /// The bridge is connected; the port name is reported for `status`.
    Connected { port: String },
    /// The bridge went away; the thread is retrying with backoff.
    Disconnected,
    /// A physical button press, already debounced and applied on the ESP.
    Button(ButtonEvent),
}

/// Bridge connection state, reported through the `status` API.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EspStatus {
    /// Whether the bridge is currently connected and synced.
    pub connected: bool,
    /// Port name of the current connection, if any.
    pub port: Option<String>,
}

/// Handle returned by [`spawn`]: the daemon plugs these pieces into its
/// state and main loop.
pub struct SerialHandle {
    /// Outgoing-message channel for [`EspLink`] and the capture thread.
    pub tx: Sender<Message>,
    /// [`Link`] implementation for the daemon's `send_all`.
    pub link: EspLink,
    /// Events for the daemon main loop.
    pub events: Receiver<SerialEvent>,
    /// Commands for the serial thread (config resync).
    pub commands: Sender<Command>,
    /// Shared connection state for `status`.
    pub status: Arc<Mutex<EspStatus>>,
}

/// [`Link`] backed by the serial thread's TX queue.
///
/// `send` never blocks: a full queue (bridge offline or busy) is reported as
/// [`LinkError::Busy`]; the state machine already persisted the change, and
/// the reconnect resync restores it on the bridge.
pub struct EspLink {
    tx: Sender<Message>,
}

impl EspLink {
    /// Clone of the outgoing channel for other producers (capture thread).
    pub fn sender(&self) -> Sender<Message> {
        self.tx.clone()
    }
}

impl Link for EspLink {
    fn send(&mut self, message: &Message) -> Result<(), LinkError> {
        self.tx.try_send(*message).map_err(|_| LinkError::Busy)
    }
}

/// Spawn the serial thread; returns once the thread is running.
pub fn spawn(config: Config, port_override: Option<String>) -> Result<SerialHandle, io::Error> {
    let (tx, rx) = bounded(TX_QUEUE);
    let (event_tx, events) = bounded(TX_QUEUE);
    let (command_tx, commands) = bounded(TX_QUEUE);
    let status = Arc::new(Mutex::new(EspStatus::default()));
    let thread_status = Arc::clone(&status);
    std::thread::Builder::new()
        .name("ambylight-serial".into())
        .spawn(move || run(config, port_override, rx, event_tx, commands, thread_status))?;
    Ok(SerialHandle {
        link: EspLink { tx: tx.clone() },
        tx,
        events,
        commands: command_tx,
        status,
    })
}

/// Serial thread main loop: connect → handshake → sync → serve, reconnect on
/// failure.
fn run(
    mut config: Config,
    port_override: Option<String>,
    rx: Receiver<Message>,
    events: Sender<SerialEvent>,
    commands: Receiver<Command>,
    status: Arc<Mutex<EspStatus>>,
) {
    let mut port: Option<Box<dyn SerialPort>> = None;
    let mut decoder = StreamDecoder::new();
    let mut frame = [0u8; MAX_FRAME_LEN];
    let mut seq: u16 = 0;
    let mut acked = false;
    let mut backoff = BACKOFF_MIN;
    let mut next_attempt = Instant::now();

    loop {
        // Commands apply in any state: a resync while offline only updates
        // the cached config (the sync itself happens on the next connect).
        while let Ok(Command::Resync(new)) = commands.try_recv() {
            config = new;
            if port.is_some() {
                if let Err(err) = push_sync(&mut port, &config, &mut seq, &mut frame) {
                    eprintln!("ambylight daemon: resync failed: {err}");
                    drop_connection(&mut port, &mut acked, &events, &status);
                    next_attempt = Instant::now();
                }
            }
        }

        if port.is_none() {
            // Offline: retry on the backoff schedule, waking early for
            // commands.
            let now = Instant::now();
            if now >= next_attempt {
                match open_port(&port_override) {
                    Ok(mut opened) => {
                        if let Err(err) = opened.set_timeout(READ_POLL) {
                            eprintln!("ambylight daemon: port timeout setup failed: {err}");
                        }
                        let name = opened
                            .name()
                            .unwrap_or_else(|| port_override.clone().unwrap_or_default());
                        decoder.clear();
                        acked = false;
                        // Drop messages queued while offline: the sync below
                        // restores the bridge state from the current config.
                        while rx.try_recv().is_ok() {}
                        port = Some(opened);
                        backoff = BACKOFF_MIN;
                        let _ = events.send(SerialEvent::Connected { port: name.clone() });
                        set_status(&status, true, Some(&name));
                        if let Err(err) = push_sync(&mut port, &config, &mut seq, &mut frame) {
                            eprintln!("ambylight daemon: initial sync failed: {err}");
                            drop_connection(&mut port, &mut acked, &events, &status);
                            next_attempt = Instant::now();
                        }
                    }
                    Err(err) => {
                        eprintln!("ambylight daemon: ESP connect failed: {err}");
                        backoff = (backoff * 2).min(BACKOFF_MAX);
                        next_attempt = Instant::now() + backoff;
                    }
                }
            } else {
                std::thread::sleep(BACKOFF_STEP.min(next_attempt - Instant::now()));
            }
            continue;
        }

        // Online: read frames, then flush the outgoing queue. A failed write
        // or EOF drops the connection; the outer loop reconnects with backoff.
        let mut failed = false;
        if let Some(p) = port.as_mut() {
            let mut readable = false;
            match p.read(&mut frame[..READ_CHUNK]) {
                Ok(0) => {
                    // EOF: the device went away (unplug/reset).
                    failed = true;
                }
                Ok(read) => {
                    decoder.push(&frame[..read]);
                    readable = true;
                }
                Err(err) if err.kind() == io::ErrorKind::TimedOut => {}
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => {
                    eprintln!("ambylight daemon: ESP read failed: {err}");
                    failed = true;
                }
            }

            if readable && !failed {
                'frames: loop {
                    match decoder.next_frame() {
                        Ok(Some((_seq, message))) => match message {
                            Message::Hello(_) => {
                                // One handshake per connection; the ESP
                                // re-sends `Hello` every few seconds and must
                                // not trigger a full resync each time.
                                if !acked {
                                    acked = true;
                                    seq = seq.wrapping_add(1);
                                    let ack = sync::hello_ack(&config);
                                    if let Err(err) =
                                        write_message(p, &Message::HelloAck(ack), seq, &mut frame)
                                    {
                                        eprintln!("ambylight daemon: HelloAck failed: {err}");
                                        failed = true;
                                        break 'frames;
                                    }
                                }
                            }
                            Message::ButtonEvent(event) => {
                                // Daemon gone: nothing to do.
                                if events.send(SerialEvent::Button(event)).is_err() {
                                    break 'frames;
                                }
                            }
                            // Acks/Nacks answer our own messages; everything
                            // else is host-originated noise.
                            _ => {}
                        },
                        Ok(None) => break,
                        // Malformed frame: the decoder resynchronises on the
                        // next magic sequence.
                        Err(_) => continue,
                    }
                }
            }

            if !failed {
                // Drain the outgoing queue; a write failure drops the
                // connection.
                while let Ok(message) = rx.try_recv() {
                    seq = seq.wrapping_add(1);
                    if let Err(err) = write_message(p, &message, seq, &mut frame) {
                        eprintln!("ambylight daemon: ESP write failed: {err}");
                        failed = true;
                        break;
                    }
                }
            }
        }

        if failed {
            drop_connection(&mut port, &mut acked, &events, &status);
            next_attempt = Instant::now();
        }
    }
}

/// Read buffer; frames are at most [`MAX_FRAME_LEN`] bytes, but USB CDC can
/// deliver in smaller chunks.
const READ_CHUNK: usize = 1024;

/// Open the bridge port: explicit override first, then auto-detect the
/// ESP32-C6 USB Serial/JTAG device.
fn open_port(port_override: &Option<String>) -> Result<Box<dyn SerialPort>, serialport::Error> {
    if let Some(path) = port_override {
        return serialport::new(path, BAUD_RATE).open();
    }
    let ports = serialport::available_ports()?;
    for info in &ports {
        let usb = match &info.port_type {
            SerialPortType::UsbPort(usb) => usb,
            _ => continue,
        };
        if usb.vid == ESP32_C6_VID || usb.pid == ESP32_C6_PID {
            return serialport::new(&info.port_name, BAUD_RATE).open();
        }
    }
    Err(serialport::Error::new(
        serialport::ErrorKind::NoDevice,
        "no ESP32-C6 bridge found (set daemon.port to override)",
    ))
}

/// Push the full host state onto a freshly connected bridge.
fn push_sync(
    port: &mut Option<Box<dyn SerialPort>>,
    config: &Config,
    seq: &mut u16,
    frame: &mut [u8; MAX_FRAME_LEN],
) -> io::Result<()> {
    let Some(port) = port.as_mut() else {
        return Ok(());
    };
    for message in sync::esp_sync(config) {
        *seq = seq.wrapping_add(1);
        write_message(port, &message, *seq, frame)?;
    }
    port.flush()
}

/// Encode and write one message.
fn write_message(
    port: &mut Box<dyn SerialPort>,
    message: &Message,
    seq: u16,
    frame: &mut [u8; MAX_FRAME_LEN],
) -> io::Result<()> {
    let len = encode_message(message, seq, frame)
        .map_err(|err| io::Error::other(format!("encode {message:?}: {err}")))?;
    port.write_all(&frame[..len])?;
    port.flush()
}

/// Drop a broken connection and report it.
fn drop_connection(
    port: &mut Option<Box<dyn SerialPort>>,
    acked: &mut bool,
    events: &Sender<SerialEvent>,
    status: &Arc<Mutex<EspStatus>>,
) {
    *port = None;
    *acked = false;
    let _ = events.send(SerialEvent::Disconnected);
    set_status(status, false, None);
}

/// Update the shared `status` state.
fn set_status(status: &Arc<Mutex<EspStatus>>, connected: bool, port: Option<&str>) {
    if let Ok(mut guard) = status.lock() {
        guard.connected = connected;
        guard.port = port.map(str::to_string);
    }
}

/// SIGHUP flag set by [`install_sighup`].
static SIGHUP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Install a SIGHUP handler that raises the reload flag.
///
/// `signal(2)` is the only way to observe SIGHUP without a runtime dependency
/// on a signal crate; the handler itself only stores a flag, so it is
/// async-signal-safe.
#[allow(unsafe_code)]
pub fn install_sighup() {
    unsafe {
        libc::signal(
            libc::SIGHUP,
            handle_sighup as *const () as libc::sighandler_t,
        );
    }
}

/// Whether a SIGHUP arrived since the last check.
pub fn sighup_received() -> bool {
    SIGHUP.swap(false, std::sync::atomic::Ordering::SeqCst)
}

extern "C" fn handle_sighup(_signal: libc::c_int) {
    SIGHUP.store(true, std::sync::atomic::Ordering::SeqCst);
}
