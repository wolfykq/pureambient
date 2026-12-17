//! Capture → strip streaming loop.
//!
//! One thread samples every configured `ambilight` strip at the configured
//! fps: monitor frame in, per-side zone colours out, [`Message::Frame`] onto
//! the serial TX queue. Strips in `static`/`off` mode (or with zero LEDs) are
//! skipped entirely, so a monitor only costs anything while its strip actually
//! shows ambilight. Frames are dropped rather than queued when the link is
//! busy (capacity-1 semantics per AGENTS.md: no backlog accumulation).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ambylight_core::capture::{CaptureError, MonitorInfo, ScreenSource};
use ambylight_core::modes;
use ambylight_protocol::{FrameZones, Message};
use crossbeam_channel::{bounded, Receiver, Sender};

use crate::capture::ZoneSampler;

/// Commands from the API thread into the capture thread.
pub enum StreamCommand {
    /// Configuration changed: rebuild samplers and update fps/targets.
    Config(ambylight_core::config::Config),
}

/// Spawn the capture thread; returns the command channel for the API thread.
pub fn spawn(
    source: Arc<Mutex<Box<dyn ScreenSource + Send>>>,
    tx: Sender<Message>,
    config: ambylight_core::config::Config,
) -> Result<Sender<StreamCommand>, std::io::Error> {
    let (command_tx, commands) = bounded(4);
    std::thread::Builder::new()
        .name("ambylight-capture".into())
        .spawn(move || run(source, tx, commands, config))?;
    Ok(command_tx)
}

/// One strip's sampling pipeline: which monitor, what geometry, reused output.
struct StripStream {
    monitor: String,
    sampler: ZoneSampler,
    frame: FrameZones,
}

/// Capture thread main loop.
fn run(
    source: Arc<Mutex<Box<dyn ScreenSource + Send>>>,
    tx: Sender<Message>,
    commands: Receiver<StreamCommand>,
    mut config: ambylight_core::config::Config,
) {
    let mut streams = rebuild(&config, &source);
    let mut interval = frame_interval(&config);
    let mut next = Instant::now();

    loop {
        while let Ok(StreamCommand::Config(new)) = commands.try_recv() {
            config = new;
            streams = rebuild(&config, &source);
            interval = frame_interval(&config);
            next = Instant::now();
        }

        // Pace to the configured fps: sleep until the next tick, then
        // schedule the following one from the actual wake-up time. If a tick
        // was missed (slow capture), the backlog is skipped instead of being
        // caught up in bursts.
        let now = Instant::now();
        if now < next {
            std::thread::sleep(next - now);
        }
        next = Instant::now() + interval;

        for stream in &mut streams {
            // Capture and sample under the source lock: `FrameView` borrows
            // the source's frame buffer, and nothing else contends for it in
            // the hot path.
            let Ok(mut guard) = source.lock() else {
                continue;
            };
            let outcome = match guard.capture(&stream.monitor) {
                Ok(view) => stream.sampler.sample(&view, &mut stream.frame),
                Err(CaptureError::MonitorNotFound(_)) => {
                    // Hotplug/renamed output: the source re-enumerates on
                    // the next capture; drop this tick.
                    continue;
                }
                Err(err) => {
                    eprintln!(
                        "ambylight daemon: capture '{}' failed: {err}",
                        stream.monitor
                    );
                    continue;
                }
            };
            if outcome.is_err() {
                continue;
            }
            if tx.try_send(Message::Frame(stream.frame)).is_err() {
                // Link busy/offline: drop the rest of this tick's frames.
                break;
            }
        }
    }
}

/// Frame period for the configured fps; at least one tick.
fn frame_interval(config: &ambylight_core::config::Config) -> Duration {
    Duration::from_secs(1) / config.daemon.fps.max(1) as u32
}

/// Build the per-strip sampling pipelines for a config change.
///
/// Only enabled strips in `ambilight` mode with at least one zone are kept;
/// everything else (static, off, zero LEDs, missing monitors) is skipped.
fn rebuild(
    config: &ambylight_core::config::Config,
    source: &Arc<Mutex<Box<dyn ScreenSource + Send>>>,
) -> Vec<StripStream> {
    let monitors = match source.lock() {
        Ok(mut guard) => guard.list_monitors().unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    let ambilight_id = modes::mode_by_name("ambilight").map_or(1, |m| m.id);
    let mut streams = Vec::new();
    for (index, strip) in config.strips.iter().enumerate() {
        if strip.enabled == Some(false) {
            continue;
        }
        let mode_id =
            modes::mode_by_name(strip.mode.as_deref().unwrap_or("ambilight")).map_or(1, |m| m.id);
        if mode_id != ambilight_id {
            continue;
        }
        let strip_id = strip.id.unwrap_or(index as u8);
        let name = strip
            .monitor
            .clone()
            .or_else(|| primary_monitor(&monitors).map(|m| m.name.clone()));
        let Some(name) = name else {
            eprintln!(
                "ambylight daemon: strip {strip_id}: no monitor configured and no primary found"
            );
            continue;
        };
        let Some(monitor) = monitors.iter().find(|monitor| monitor.name == name) else {
            eprintln!("ambylight daemon: strip {strip_id}: monitor '{name}' not found");
            continue;
        };
        let leds = strip.leds.unwrap_or_default();
        let counts = [leds.top, leds.right, leds.bottom, leds.left];
        let Ok(frame) = FrameZones::with_counts(strip_id, counts) else {
            eprintln!("ambylight daemon: strip {strip_id}: invalid LED counts {counts:?}");
            continue;
        };
        if frame.total() == 0 {
            continue;
        }
        let sampler = ZoneSampler::new(monitor.width, monitor.height, counts);
        streams.push(StripStream {
            monitor: name,
            sampler,
            frame,
        });
    }
    streams
}

/// The primary monitor, falling back to the first listed one.
///
/// xcap does not always report `is_primary` (Hyprland compositors in
/// particular), so a config without an explicit `monitor` still needs a
/// target.
fn primary_monitor(monitors: &[MonitorInfo]) -> Option<&MonitorInfo> {
    monitors
        .iter()
        .find(|monitor| monitor.primary)
        .or_else(|| monitors.first())
}
