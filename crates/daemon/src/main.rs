//! Thin `ambylight-daemon` binary: argument parsing plus [`Daemon::run`].
//!
//! All logic lives in the library; this file only wires up stdio.

use std::process::ExitCode;

use ambylight_daemon::Daemon;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let config_path = match args.first() {
        Some(path) if path == "--config" || path == "-c" => {
            args.get(1).map(std::path::PathBuf::from).or_else(|| {
                eprintln!("usage: ambylight-daemon [--config PATH]");
                std::process::exit(2);
            })
        }
        Some(path) => {
            eprintln!("unknown argument: {path}");
            std::process::exit(2);
        }
        None => None,
    };

    match Daemon::load(config_path.as_deref()) {
        Ok(daemon) => match daemon.run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("ambylight daemon: {err}");
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            eprintln!("ambylight daemon: {err}");
            ExitCode::FAILURE
        }
    }
}
