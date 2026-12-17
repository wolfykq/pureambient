//! Screen capture abstraction.
//!
//! The daemon owns a [`ScreenSource`] implementation; tests and the CLI use
//! mocks. Implementations live in the `daemon` crate (stage D); this trait is
//! the stable contract between capture and the rest of the system.

use thiserror::Error;

/// One physical monitor as reported by the capture backend.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MonitorInfo {
    /// Backend name, e.g. `DP-1`, `HDMI-1` (config `strips.monitor`).
    pub name: String,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Top-left position in the global coordinate space.
    pub x: i32,
    /// Y coordinate of the top-left corner.
    pub y: i32,
    /// Whether this is the primary monitor (config default selector).
    pub primary: bool,
}

/// Zero-copy view of a captured frame.
///
/// Pixels are in the format reported by the backend; sampling code must not
/// assume RGBA8 without checking [`FrameView::format`].
#[derive(Clone, Copy, Debug)]
pub struct FrameView<'a> {
    /// Pixel format tag: `"rgba8"` (xcap), `"bgra8"` (portal), `"rgbx8"` or
    /// `"argb8"` (wayland screencopy on compositors that only expose ARGB).
    pub format: &'static str,
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Bytes per row (may exceed `width * bytes_per_pixel`).
    pub stride: usize,
    /// Raw pixel bytes.
    pub data: &'a [u8],
}

impl FrameView<'_> {
    /// Bytes per pixel for the given format tag.
    pub fn bytes_per_pixel(format: &str) -> Option<usize> {
        match format {
            "rgba8" | "bgra8" | "argb8" | "rgbx8" => Some(4),
            "rgb8" => Some(3),
            _ => None,
        }
    }
}

/// Errors of the capture backend.
#[derive(Debug, Error)]
pub enum CaptureError {
    /// Backend not available on this system/session.
    #[error("screen capture backend unavailable: {0}")]
    Unavailable(String),
    /// Requested monitor does not exist (hotplug, renamed).
    #[error("monitor '{0}' not found")]
    MonitorNotFound(String),
    /// Backend-specific capture failure.
    #[error("capture failed: {0}")]
    Failed(String),
}

/// Screen capture backend contract.
pub trait ScreenSource {
    /// List currently connected monitors.
    fn list_monitors(&mut self) -> Result<Vec<MonitorInfo>, CaptureError>;

    /// Capture the whole area of one monitor; the view is valid only until
    /// the next call.
    fn capture(&mut self, monitor: &str) -> Result<FrameView<'_>, CaptureError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_per_pixel_known_formats() {
        assert_eq!(FrameView::bytes_per_pixel("rgba8"), Some(4));
        assert_eq!(FrameView::bytes_per_pixel("bgra8"), Some(4));
        assert_eq!(FrameView::bytes_per_pixel("argb8"), Some(4));
        assert_eq!(FrameView::bytes_per_pixel("rgb8"), Some(3));
        assert_eq!(FrameView::bytes_per_pixel("unknown"), None);
    }
}
