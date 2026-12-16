//! Screen capture backends and the per-side zone sampler.
//!
//! [`XcapSource`] implements [`ScreenSource`] on top of `xcap` (X11 `GetImage`
//! on Xorg, PipeWire portal on Wayland, CoreGraphics on macOS, GDI on
//! Windows). [`crate::capture_wayland::WlrScreencopySource`] is the direct
//! Wayland fast path used preferentially by [`default_source`]. [`ZoneSampler`]
//! turns one captured monitor frame into per-side zone pixels for a protocol
//! [`FrameZones`]: geometry is computed once, the sampling hot path allocates
//! nothing. [`MockSource`] is a deterministic test-pattern source for headless
//! tests.

use ambylight_core::capture::{CaptureError, FrameView, MonitorInfo, ScreenSource};
use ambylight_protocol::FrameZones;

/// Build the capture backend for this session.
///
/// Preference order: direct Wayland screencopy (~15 ms per 1080p frame) when
/// the compositor implements `zwlr_screencopy_manager_v1`, otherwise
/// [`XcapSource`] (portal/X11/macOS/Windows; the portal path is ~500 ms per
/// frame). `AMBYLIGHT_CAPTURE=wayland` or `AMBYLIGHT_CAPTURE=xcap` forces one
/// backend; any other value is an error.
pub fn default_source() -> Result<Box<dyn ScreenSource + Send>, CaptureError> {
    match std::env::var("AMBYLIGHT_CAPTURE").as_deref() {
        Ok("wayland") => Ok(Box::new(
            crate::capture_wayland::WlrScreencopySource::try_new()?,
        )),
        Ok("xcap") => Ok(Box::new(XcapSource::new())),
        Ok(other) => Err(CaptureError::Unavailable(format!(
            "unknown capture backend '{other}' (expected 'wayland' or 'xcap')"
        ))),
        _ => match crate::capture_wayland::WlrScreencopySource::try_new() {
            Ok(source) => Ok(Box::new(source)),
            Err(err) => {
                eprintln!(
                    "ambylight daemon: direct screencopy unavailable ({err}), falling back to xcap"
                );
                Ok(Box::new(XcapSource::new()))
            }
        },
    }
}

/// Screen capture via [`xcap`].
///
/// Monitor handles are cached between calls; `capture` re-enumerates once when
/// the requested monitor is missing (hotplug, renamed output).
#[derive(Default)]
pub struct XcapSource {
    monitors: Vec<xcap::Monitor>,
    frame: Option<xcap::image::RgbaImage>,
}

impl XcapSource {
    /// Create an empty source; monitors are enumerated lazily.
    pub fn new() -> Self {
        Self::default()
    }
}

impl ScreenSource for XcapSource {
    fn list_monitors(&mut self) -> Result<Vec<MonitorInfo>, CaptureError> {
        let all = xcap::Monitor::all().map_err(|err| CaptureError::Unavailable(err.to_string()))?;
        let mut infos = Vec::with_capacity(all.len());
        for monitor in &all {
            infos.push(MonitorInfo {
                name: monitor
                    .name()
                    .map_err(|err| CaptureError::Failed(err.to_string()))?,
                width: monitor
                    .width()
                    .map_err(|err| CaptureError::Failed(err.to_string()))?,
                height: monitor
                    .height()
                    .map_err(|err| CaptureError::Failed(err.to_string()))?,
                x: monitor
                    .x()
                    .map_err(|err| CaptureError::Failed(err.to_string()))?,
                y: monitor
                    .y()
                    .map_err(|err| CaptureError::Failed(err.to_string()))?,
                primary: monitor.is_primary().unwrap_or(false),
            });
        }
        self.monitors = all;
        Ok(infos)
    }

    fn capture(&mut self, monitor: &str) -> Result<FrameView<'_>, CaptureError> {
        let mut index = self
            .monitors
            .iter()
            .position(|handle| handle.name().ok().as_deref() == Some(monitor));
        if index.is_none() {
            // Hotplug: the cached list is stale; enumerate once and retry.
            self.list_monitors()?;
            index = self
                .monitors
                .iter()
                .position(|handle| handle.name().ok().as_deref() == Some(monitor));
        }
        let Some(index) = index else {
            return Err(CaptureError::MonitorNotFound(monitor.to_string()));
        };
        let image = self.monitors[index]
            .capture_image()
            .map_err(|err| CaptureError::Failed(err.to_string()))?;
        self.frame = Some(image);
        let Some(frame) = self.frame.as_ref() else {
            return Err(CaptureError::Failed("frame buffer missing".to_string()));
        };
        Ok(FrameView {
            format: "rgba8",
            width: frame.width(),
            height: frame.height(),
            // RGBA8 rows are contiguous.
            stride: frame.width() as usize * 4,
            data: frame.as_raw(),
        })
    }
}

/// Per-side sampling geometry for one strip.
///
/// Built once from the monitor size and per-side LED counts; `zones[i]` is the
/// rectangle `[x0, x1) × [y0, y1)` in absolute monitor pixels that zone `i`
/// averages over.
#[derive(Debug)]
struct SideSampler {
    count: usize,
    zones: Vec<ZoneRect>,
}

/// Absolute rectangle on the monitor to average.
#[derive(Clone, Copy, Debug)]
struct ZoneRect {
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
}

/// Band thickness as a percentage of the monitor's perpendicular size.
const BAND_PERCENT: u32 = 5;
/// Sampling step in pixels inside each zone band.
const SAMPLE_STEP: u32 = 8;

/// Per-side zone sampler: one captured frame in, per-side zone colours out.
///
/// The geometry depends only on the monitor size and LED counts, so it is
/// built once per strip configuration change; [`ZoneSampler::sample`] itself
/// performs no allocations.
#[derive(Debug)]
pub struct ZoneSampler {
    width: u32,
    height: u32,
    sides: [SideSampler; 4],
}

impl ZoneSampler {
    /// Build the sampler for a monitor of the given size and per-side LED
    /// counts (wire order `[top, right, bottom, left]`); sides with zero LEDs
    /// are not sampled.
    pub fn new(width: u32, height: u32, leds: [u8; 4]) -> Self {
        let sides = [
            build_side(SideKind::Top, width, height, leds[0]),
            build_side(SideKind::Right, width, height, leds[1]),
            build_side(SideKind::Bottom, width, height, leds[2]),
            build_side(SideKind::Left, width, height, leds[3]),
        ];
        Self {
            width,
            height,
            sides,
        }
    }

    /// Monitor geometry this sampler was built for.
    pub const fn geometry(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Sample `frame` into `out`.
    ///
    /// `out` must have been created with [`FrameZones::with_counts`] using the
    /// same per-side counts the sampler was built with.
    pub fn sample(&self, frame: &FrameView<'_>, out: &mut FrameZones) -> Result<(), CaptureError> {
        let Some((ro, go, bo)) = channel_offsets(frame.format) else {
            return Err(CaptureError::Failed(format!(
                "unsupported frame format '{}'",
                frame.format
            )));
        };
        if frame.width != self.width || frame.height != self.height {
            return Err(CaptureError::Failed(
                "frame size does not match sampler geometry".to_string(),
            ));
        }
        let mut base = 0usize;
        for side in &self.sides {
            for (index, rect) in side.zones.iter().enumerate() {
                if base + index >= out.len {
                    return Err(CaptureError::Failed(
                        "output frame does not match sampler counts".to_string(),
                    ));
                }
                out.pixels[base + index] = self.average_zone(frame, *rect, ro, go, bo);
            }
            base += side.count;
        }
        Ok(())
    }

    /// Average one zone rectangle with a fixed sampling step.
    fn average_zone(
        &self,
        frame: &FrameView<'_>,
        rect: ZoneRect,
        ro: usize,
        go: usize,
        bo: usize,
    ) -> ambylight_protocol::Rgb8 {
        let mut sums = [0u32; 3];
        let mut samples = 0u32;
        let mut y = rect.y0;
        while y < rect.y1 {
            let row = y as usize * frame.stride;
            let mut x = rect.x0;
            while x < rect.x1 {
                let offset = row + x as usize * 4;
                sums[0] += frame.data[offset + ro] as u32;
                sums[1] += frame.data[offset + go] as u32;
                sums[2] += frame.data[offset + bo] as u32;
                samples += 1;
                x += SAMPLE_STEP;
            }
            y += SAMPLE_STEP;
        }
        if samples == 0 {
            return ambylight_protocol::Rgb8::default();
        }
        ambylight_protocol::Rgb8::new(
            (sums[0] / samples) as u8,
            (sums[1] / samples) as u8,
            (sums[2] / samples) as u8,
        )
    }
}

/// Which monitor edge a side strips along.
#[derive(Clone, Copy)]
enum SideKind {
    Top,
    Right,
    Bottom,
    Left,
}

/// Build the zone rectangles for one side.
fn build_side(kind: SideKind, width: u32, height: u32, count: u8) -> SideSampler {
    let count = count as usize;
    if count == 0 {
        return SideSampler {
            count: 0,
            zones: Vec::new(),
        };
    }
    let band_x = (width * BAND_PERCENT / 100).max(1);
    let band_y = (height * BAND_PERCENT / 100).max(1);
    let mut zones = Vec::with_capacity(count);
    match kind {
        SideKind::Top => {
            let step = width / count as u32;
            for i in 0..count as u32 {
                zones.push(ZoneRect {
                    x0: i * step,
                    y0: 0,
                    x1: (i + 1) * step,
                    y1: band_y,
                });
            }
        }
        SideKind::Bottom => {
            let step = width / count as u32;
            for i in 0..count as u32 {
                zones.push(ZoneRect {
                    x0: i * step,
                    y0: height - band_y,
                    x1: (i + 1) * step,
                    y1: height,
                });
            }
        }
        SideKind::Left => {
            let step = height / count as u32;
            for i in 0..count as u32 {
                zones.push(ZoneRect {
                    x0: 0,
                    y0: i * step,
                    x1: band_x,
                    y1: (i + 1) * step,
                });
            }
        }
        SideKind::Right => {
            let step = height / count as u32;
            for i in 0..count as u32 {
                zones.push(ZoneRect {
                    x0: width - band_x,
                    y0: i * step,
                    x1: width,
                    y1: (i + 1) * step,
                });
            }
        }
    }
    SideSampler { count, zones }
}

/// (red, green, blue) byte offsets within a pixel for the given format.
fn channel_offsets(format: &str) -> Option<(usize, usize, usize)> {
    match format {
        "rgba8" | "rgbx8" | "rgb8" => Some((0, 1, 2)),
        "bgra8" => Some((2, 1, 0)),
        "argb8" => Some((1, 2, 3)),
        _ => None,
    }
}

/// Deterministic test-pattern source for headless tests.
///
/// Two fake monitors and a gradient that moves with every capture, so tests
/// can assert that frames actually change.
#[derive(Debug, Default)]
pub struct MockSource {
    monitors: Vec<MonitorInfo>,
    frame: Vec<u8>,
    step: u32,
}

impl MockSource {
    /// Two fake monitors: `MOCK-1` (640×360, primary) and `MOCK-2` (320×180).
    pub fn new() -> Self {
        Self {
            monitors: vec![
                MonitorInfo {
                    name: "MOCK-1".to_string(),
                    width: 640,
                    height: 360,
                    x: 0,
                    y: 0,
                    primary: true,
                },
                MonitorInfo {
                    name: "MOCK-2".to_string(),
                    width: 320,
                    height: 180,
                    x: 640,
                    y: 0,
                    primary: false,
                },
            ],
            frame: Vec::new(),
            step: 0,
        }
    }

    /// Simulate hotplug: drop a monitor by name.
    pub fn unplug(&mut self, name: &str) {
        self.monitors.retain(|monitor| monitor.name != name);
    }
}

impl ScreenSource for MockSource {
    fn list_monitors(&mut self) -> Result<Vec<MonitorInfo>, CaptureError> {
        Ok(self.monitors.clone())
    }

    fn capture(&mut self, monitor: &str) -> Result<FrameView<'_>, CaptureError> {
        let Some(info) = self
            .monitors
            .iter()
            .find(|candidate| candidate.name == monitor)
        else {
            return Err(CaptureError::MonitorNotFound(monitor.to_string()));
        };
        let width = info.width as usize;
        let height = info.height as usize;
        self.frame.resize(width * height * 4, 0);
        for y in 0..height {
            for x in 0..width {
                let offset = (y * width + x) * 4;
                self.frame[offset] = (x + self.step as usize * 7) as u8;
                self.frame[offset + 1] = (y + self.step as usize * 13) as u8;
                self.frame[offset + 2] = 128;
                self.frame[offset + 3] = 255;
            }
        }
        self.step = self.step.wrapping_add(1);
        Ok(FrameView {
            format: "rgba8",
            width: info.width,
            height: info.height,
            stride: width * 4,
            data: &self.frame,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_lists_two_monitors() {
        let mut source = MockSource::new();
        let monitors = source.list_monitors().unwrap();
        assert_eq!(monitors.len(), 2);
        assert!(monitors[0].primary);
        assert!(!monitors[1].primary);
    }

    #[test]
    fn mock_capture_pattern_changes() {
        let mut source = MockSource::new();
        let first = source.capture("MOCK-1").unwrap();
        let first_pixel = first.data[0];
        let (width, height, stride) = (first.width, first.height, first.stride);
        let second = source.capture("MOCK-1").unwrap();
        assert_ne!(first_pixel, second.data[0]);
        assert_eq!(width, 640);
        assert_eq!(height, 360);
        assert_eq!(stride, 640 * 4);
    }

    #[test]
    fn mock_hotplug_unknown_monitor() {
        let mut source = MockSource::new();
        source.unplug("MOCK-2");
        let error = source.capture("MOCK-2").unwrap_err();
        assert!(matches!(error, CaptureError::MonitorNotFound(_)));
        assert_eq!(source.list_monitors().unwrap().len(), 1);
    }

    fn filled_data(width: u32, height: u32, fill: [u8; 3]) -> Vec<u8> {
        let mut data = vec![0u8; width as usize * height as usize * 4];
        for pixel in data.chunks_mut(4) {
            pixel[0] = fill[0];
            pixel[1] = fill[1];
            pixel[2] = fill[2];
            pixel[3] = 255;
        }
        data
    }

    fn rgba_view(data: &[u8], width: u32, height: u32) -> FrameView<'_> {
        FrameView {
            format: "rgba8",
            width,
            height,
            stride: width as usize * 4,
            data,
        }
    }

    #[test]
    fn sampler_uniform_frame_averages_to_fill() {
        let sampler = ZoneSampler::new(100, 100, [4, 0, 2, 0]);
        let mut out = FrameZones::with_counts(0, [4, 0, 2, 0]).unwrap();
        let data = filled_data(100, 100, [10, 20, 30]);
        let frame = rgba_view(&data, 100, 100);
        sampler.sample(&frame, &mut out).unwrap();
        assert_eq!(out.len, 6);
        for pixel in &out.pixels[..6] {
            assert_eq!(*pixel, ambylight_protocol::Rgb8::new(10, 20, 30));
        }
    }

    #[test]
    fn sampler_geometry_mismatch_rejected() {
        let sampler = ZoneSampler::new(100, 100, [1, 0, 0, 0]);
        let mut out = FrameZones::with_counts(0, [1, 0, 0, 0]).unwrap();
        let data = filled_data(99, 100, [0, 0, 0]);
        let frame = rgba_view(&data, 99, 100);
        assert!(sampler.sample(&frame, &mut out).is_err());
    }

    #[test]
    fn sampler_unknown_format_rejected() {
        let sampler = ZoneSampler::new(100, 100, [1, 0, 0, 0]);
        let mut out = FrameZones::with_counts(0, [1, 0, 0, 0]).unwrap();
        let data = vec![0u8; 100 * 100 * 4];
        let frame = FrameView {
            format: "yuy2",
            width: 100,
            height: 100,
            stride: 200,
            data: &data,
        };
        assert!(sampler.sample(&frame, &mut out).is_err());
    }

    #[test]
    fn sampler_bgra_channels_swapped() {
        let sampler = ZoneSampler::new(16, 16, [1, 0, 0, 0]);
        let mut out = FrameZones::with_counts(0, [1, 0, 0, 0]).unwrap();
        let mut data = vec![0u8; 16 * 16 * 4];
        for pixel in data.chunks_mut(4) {
            pixel[0] = 200; // blue in BGRA
            pixel[1] = 100;
            pixel[2] = 50; // red in BGRA
            pixel[3] = 255;
        }
        let frame = FrameView {
            format: "bgra8",
            width: 16,
            height: 16,
            stride: 64,
            data: &data,
        };
        sampler.sample(&frame, &mut out).unwrap();
        assert_eq!(out.pixels[0], ambylight_protocol::Rgb8::new(50, 100, 200));
    }

    #[test]
    fn sampler_argb_channels_at_offset_one() {
        let sampler = ZoneSampler::new(16, 16, [1, 0, 0, 0]);
        let mut out = FrameZones::with_counts(0, [1, 0, 0, 0]).unwrap();
        let mut data = vec![0u8; 16 * 16 * 4];
        for pixel in data.chunks_mut(4) {
            pixel[0] = 255; // alpha, must be ignored
            pixel[1] = 50; // red in ARGB
            pixel[2] = 100;
            pixel[3] = 200; // blue in ARGB
        }
        let frame = FrameView {
            format: "argb8",
            width: 16,
            height: 16,
            stride: 64,
            data: &data,
        };
        sampler.sample(&frame, &mut out).unwrap();
        assert_eq!(out.pixels[0], ambylight_protocol::Rgb8::new(50, 100, 200));
    }

    #[test]
    fn sampler_zero_led_sides_untouched() {
        let sampler = ZoneSampler::new(64, 64, [0, 0, 0, 3]);
        let mut out = FrameZones::with_counts(0, [0, 0, 0, 3]).unwrap();
        let data = filled_data(64, 64, [7, 7, 7]);
        let frame = rgba_view(&data, 64, 64);
        sampler.sample(&frame, &mut out).unwrap();
        assert_eq!(out.len, 3);
    }
}
