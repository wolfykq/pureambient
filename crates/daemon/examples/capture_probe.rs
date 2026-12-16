//! Diagnostic: per-capture latency of the default capture backend.
//!
//! Prints the wall time of each individual `capture` call so that a slow path
//! (e.g. the Wayland portal through xcap) is visible frame by frame.

use std::time::Instant;

use ambylight_daemon::capture::default_source;

fn main() {
    let mut source = default_source().expect("capture backend unavailable");
    let monitors = source.list_monitors().expect("list_monitors failed");
    println!("monitors: {}", monitors.len());
    for monitor in &monitors {
        println!("  {} {}x{}", monitor.name, monitor.width, monitor.height);
    }

    let target = monitors.first().expect("at least one monitor").name.clone();
    for i in 0..5 {
        let start = Instant::now();
        match source.capture(&target) {
            Ok(view) => println!(
                "capture {i}: {} ms ({}x{} stride {})",
                start.elapsed().as_millis(),
                view.width,
                view.height,
                view.stride
            ),
            Err(err) => println!(
                "capture {i}: ERROR after {} ms: {err}",
                start.elapsed().as_millis()
            ),
        }
    }
}
