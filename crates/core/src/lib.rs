//! Core business logic for Ambylight: config model, validation, mode registry,
//! capture abstractions and daemon API types.
//!
//! This crate must stay free of CLI/terminal concerns so that `cli`, `daemon`
//! and future `tui`/`gui` can share it.

#![deny(missing_docs)]

pub mod api;
pub mod capture;
// Config DTO fields mirror the TOML schema documented in docs/config.md.
#[allow(missing_docs)]
pub mod config;
pub mod modes;
pub mod paths;
pub mod state;
pub mod sync;

pub use api::{Request, Response, API_VERSION};
pub use capture::{CaptureError, FrameView, MonitorInfo, ScreenSource};
pub use config::{
    ButtonConfig, Config, DaemonConfig, DisplayConfig, Leds, Reverse, Side, StripConfig,
};
pub use modes::Mode;
pub use paths::{config_path, socket_path};
pub use state::{
    format_hex_color, parse_hex_color, ModeEngine, Outgoing, StateError, BRIGHTNESS_STEP,
    DEFAULT_STATIC_COLOR,
};
