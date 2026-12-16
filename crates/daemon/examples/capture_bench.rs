//! Capture benchmark: xcap latency, zone-sampling cost and resource usage.
//!
//! Run on a live desktop session:
//!
//! ```text
//! cargo run -p ambylight-daemon --example capture_bench
//! ```
//!
//! Reports per-monitor capture latency, per-strip sampling latency and
//! CPU/RSS usage against the budgets in `docs/performance.md`
//! (≤ 5 % of one core at 2 strips / 30 FPS, stable RSS, capture+sample under
//! the 33.3 ms frame budget).

use std::time::{Duration, Instant};

use ambylight_daemon::capture::{default_source, ZoneSampler};
use ambylight_protocol::FrameZones;

/// Frames to run through the capture+sample loop.
const FRAMES: u32 = 300;
/// Per-side LED counts used for both benchmark strips (64 zones each).
const LEDS: [u8; 4] = [16, 16, 16, 16];
/// Target frame interval for the paced loop.
const FRAME_BUDGET: Duration = Duration::from_millis(1000 / 30);

fn main() {
    let mut source = default_source().unwrap_or_else(|err| {
        eprintln!("capture backend unavailable: {err}");
        std::process::exit(1);
    });
    let monitors = match source.list_monitors() {
        Ok(monitors) => monitors,
        Err(err) => {
            eprintln!("capture_bench: {err}");
            std::process::exit(1);
        }
    };
    for monitor in &monitors {
        println!(
            "monitor: {} {}x{} primary={}",
            monitor.name, monitor.width, monitor.height, monitor.primary
        );
    }
    if monitors.is_empty() {
        eprintln!("capture_bench: no monitors found");
        std::process::exit(1);
    }

    // Two strips: on different monitors when available, otherwise the second
    // strip shares the first monitor's capture.
    let strip0_monitor = monitors[0].name.clone();
    let strip1_monitor = monitors
        .get(1)
        .map(|m| m.name.clone())
        .unwrap_or_else(|| strip0_monitor.clone());
    let (w0, h0) = (monitors[0].width, monitors[0].height);
    let monitor1 = &monitors[monitors.len().min(2) - 1];
    let samplers = [
        ZoneSampler::new(w0, h0, LEDS),
        ZoneSampler::new(monitor1.width, monitor1.height, LEDS),
    ];
    let mut frames = [
        FrameZones::with_counts(0, LEDS).expect("counts within protocol limits"),
        FrameZones::with_counts(1, LEDS).expect("counts within protocol limits"),
    ];
    let shared = strip1_monitor == strip0_monitor;

    println!(
        "strips: 2 on {}{} ({} zones each), frames: {FRAMES}",
        strip0_monitor,
        if shared { " (shared capture)" } else { "" },
        u16::from(LEDS[0]) + u16::from(LEDS[1]) + u16::from(LEDS[2]) + u16::from(LEDS[3])
    );

    // Warm up: the first capture creates the per-output shm buffer and makes
    // the compositor build its capture pipeline for the output, which is tens
    // of milliseconds and would skew every measurement below.
    {
        let view = match source.capture(&strip0_monitor) {
            Ok(view) => view,
            Err(err) => fatal(&format!("warmup capture {strip0_monitor}: {err}")),
        };
        if let Err(err) = samplers[0].sample(&view, &mut frames[0]) {
            fatal(&format!("warmup sample strip 0: {err}"));
        }
        if shared {
            if let Err(err) = samplers[1].sample(&view, &mut frames[1]) {
                fatal(&format!("warmup sample strip 1: {err}"));
            }
        }
    }

    let rss_start = read_vm_rss_kb();
    let (cpu_start, ticks_per_sec) = read_proc_times();
    let wall_start = Instant::now();
    let mut capture_min = Duration::MAX;
    let mut capture_max = Duration::ZERO;
    let mut capture_sum = Duration::ZERO;
    let mut sample_sum = Duration::ZERO;
    let mut sample_max = Duration::ZERO;
    let mut workload_sum = Duration::ZERO;
    let mut captures = 0u64;
    let mut last_frame = wall_start;

    for _ in 0..FRAMES {
        // Pace the loop near the 30 FPS target even when capture is fast, so
        // the CPU measurement reflects the configured workload.
        let target = last_frame + FRAME_BUDGET;
        if target > Instant::now() {
            std::thread::sleep(target - Instant::now());
        }
        last_frame = Instant::now();

        let t0 = Instant::now();
        let view0 = match source.capture(&strip0_monitor) {
            Ok(view) => view,
            Err(err) => fatal(&format!("capture {strip0_monitor}: {err}")),
        };
        let capture0 = t0.elapsed();
        let t1 = Instant::now();
        if let Err(err) = samplers[0].sample(&view0, &mut frames[0]) {
            fatal(&format!("sample strip 0: {err}"));
        }
        let sample0 = t1.elapsed();
        let (capture1, sample1) = if shared {
            let t2 = Instant::now();
            if let Err(err) = samplers[1].sample(&view0, &mut frames[1]) {
                fatal(&format!("sample strip 1: {err}"));
            }
            (Duration::ZERO, t2.elapsed())
        } else {
            let t2 = Instant::now();
            let view1 = match source.capture(&strip1_monitor) {
                Ok(view) => view,
                Err(err) => fatal(&format!("capture {strip1_monitor}: {err}")),
            };
            let capture1 = t2.elapsed();
            let t3 = Instant::now();
            if let Err(err) = samplers[1].sample(&view1, &mut frames[1]) {
                fatal(&format!("sample strip 1: {err}"));
            }
            let sample1 = t3.elapsed();
            (capture1, sample1)
        };

        for capture in [capture0, capture1] {
            if !capture.is_zero() {
                capture_min = capture_min.min(capture);
                capture_max = capture_max.max(capture);
                capture_sum += capture;
                captures += 1;
            }
        }
        for sample in [sample0, sample1] {
            sample_sum += sample;
            sample_max = sample_max.max(sample);
        }
        workload_sum += capture0 + sample0 + capture1 + sample1;
    }
    let wall = wall_start.elapsed();
    let (cpu_end, _) = read_proc_times();
    let cpu_secs = ticks_to_secs(cpu_start, cpu_end, ticks_per_sec);
    let capture_avg = capture_sum / captures.max(1) as u32;

    println!();
    println!(
        "capture: min {} avg {} max {}",
        fmt(capture_min),
        fmt(capture_avg),
        fmt(capture_max)
    );
    println!(
        "sample:  avg {} max {}",
        fmt(sample_sum / (FRAMES * 2)),
        fmt(sample_max)
    );
    let workload = workload_sum / FRAMES;
    println!(
        "workload: avg {} per frame (capture+sample; {} budget {})",
        fmt(workload),
        fmt(FRAME_BUDGET),
        if workload < FRAME_BUDGET {
            "ok"
        } else {
            "OVER"
        }
    );
    let per_frame = wall / FRAMES;
    println!(
        "paced:   avg {} per frame ({:.1} fps; pacing sleep dominates the wall time)",
        fmt(per_frame),
        FRAMES as f64 / wall.as_secs_f64()
    );
    println!(
        "cpu:     {:.2} % of one core over {:.2} s wall",
        cpu_secs / wall.as_secs_f64() * 100.0,
        wall.as_secs_f64()
    );
    println!(
        "rss:     start {} kB, end {} kB",
        rss_start,
        read_vm_rss_kb()
    );
}

fn fatal(message: &str) -> ! {
    eprintln!("capture_bench: {message}");
    std::process::exit(1);
}

fn fmt(duration: Duration) -> String {
    format!("{:.2} ms", duration.as_secs_f64() * 1000.0)
}

/// Resident set size from `/proc/self/status`, in kB.
fn read_vm_rss_kb() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|text| {
            text.lines()
                .find(|line| line.starts_with("VmRSS:"))
                .and_then(|line| line.split_whitespace().nth(1)?.parse().ok())
        })
        .unwrap_or(0)
}

/// (utime+stime ticks, ticks per second) from `/proc/self/stat`.
fn read_proc_times() -> (u64, f64) {
    let ticks = std::fs::read_to_string("/proc/self/stat")
        .ok()
        .and_then(|text| {
            let fields: Vec<&str> = text.split_whitespace().collect();
            // Field 14 is utime, 15 stime (1-based after the comm field).
            let utime: u64 = fields.get(13)?.parse().ok()?;
            let stime: u64 = fields.get(14).and_then(|v| v.parse().ok()).unwrap_or(0);
            Some(utime + stime)
        })
        .unwrap_or(0);
    // CLK_TCK is 100 on essentially every Linux distribution.
    (ticks, 100.0)
}

fn ticks_to_secs(start: u64, end: u64, ticks_per_sec: f64) -> f64 {
    end.saturating_sub(start) as f64 / ticks_per_sec
}
