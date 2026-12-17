//! Pure LED strip logic shared between the firmware and host tests.
//!
//! Everything in this crate is deterministic arithmetic with no I/O and no
//! hardware access, so the firmware's colour pipeline, chain mapping, zone
//! interpolation, current limiting, input debouncing and NVS blob codec can be
//! unit-tested on the host (TASK §11: "host-тесты чистых функций").
//!
//! Side indices follow the protocol everywhere: `0 = top`, `1 = right`,
//! `2 = bottom`, `3 = left`.

use ambylight_protocol::{StripConfig, STRIP_STATUS_WIRE_LEN};

/// Number of sides in a strip configuration.
pub const SIDES: usize = 4;

// ---------------------------------------------------------------------------
// Chain / side geometry
// ---------------------------------------------------------------------------

/// Physical start offset of each side within the strip.
///
/// Sides are laid out in chain order: the side at chain position `i` starts
/// right after all preceding sides. Sides with `counts[i] == 0` occupy no
/// space. A side not covered by a valid chain keeps [`usize::MAX`].
pub fn side_starts(chain: [u8; 4], counts: [u8; 4]) -> [usize; SIDES] {
    let mut starts = [usize::MAX; SIDES];
    let mut pos = 0usize;
    for &side in &chain {
        let side = side as usize;
        if side < SIDES {
            starts[side] = pos;
            pos += counts[side] as usize;
        }
    }
    starts
}

/// Resolve a wire pixel index to `(side, local index within the side)`.
///
/// Wire pixels are laid out side by side in protocol order. Returns `None`
/// when the index falls beyond the total zone count.
pub fn wire_to_side_local(index: usize, counts: [u8; 4]) -> Option<(usize, usize)> {
    let mut local = index;
    for (side, &count) in counts.iter().enumerate() {
        let count = count as usize;
        if local < count {
            return Some((side, local));
        }
        local -= count;
    }
    None
}

/// Zone index driving LED number `led` of a side that has `leds` physical
/// LEDs but only `zones` transmitted zones ("interpolation by centres").
///
/// The centre of LED `led` sits at `(led + 0.5) / leds` of the side; the zone
/// covering that position is `floor((2*led + 1) * zones / (2*leds))`. With
/// `zones == leds` the mapping is the identity. The result is clamped to
/// `zones - 1` so an over-subsampled side never reads past its last zone.
pub fn zone_for_led(led: usize, leds: usize, zones: usize) -> usize {
    if zones == 0 || leds == 0 {
        return 0;
    }
    let zone = (2 * led + 1) * zones / (2 * leds);
    zone.min(zones - 1)
}

/// Physical LED index for the `local`-th zone of `side`, or `None` when the
/// side has no zones or the chain does not cover it.
///
/// `reverse_flags` bit `side` flips the traversal inside the side: zone 0
/// lands on the last physical LED of the side.
pub fn physical_pos(
    side: usize,
    local: usize,
    counts: [u8; 4],
    chain: [u8; 4],
    reverse_flags: u8,
) -> Option<usize> {
    if side >= SIDES || local >= counts[side] as usize {
        return None;
    }
    let starts = side_starts(chain, counts);
    let start = starts[side];
    if start == usize::MAX {
        return None;
    }
    let count = counts[side] as usize;
    let pos = if reverse_flags & (1 << side) != 0 {
        start + count - 1 - local
    } else {
        start + local
    };
    Some(pos)
}

// ---------------------------------------------------------------------------
// Current limiting and fades
// ---------------------------------------------------------------------------

/// Milliamperes a single WS2812/SK6812 LED draws at full white.
pub const LED_CURRENT_MA: u32 = 60;

/// Conservative current budget for a strip bus-powered from a USB host port.
/// USB 2.0 allows 500 mA; 400 mA leaves headroom for the board itself.
pub const USB_BUDGET_MA: u32 = 400;

/// Safety scale (0..=255) applied on top of the requested brightness so the
/// whole strip never draws more than [`USB_BUDGET_MA`] at full white.
///
/// Externally powered strips are unaffected in practice: their supply limits
/// the current, not the host port, but the scale is harmless (100 % brightness
/// just stays at 100 %).
pub fn current_limit_scale(total_leds: usize) -> u8 {
    if total_leds == 0 {
        return 255;
    }
    let draw_ma = LED_CURRENT_MA as u64 * total_leds as u64;
    let scale = USB_BUDGET_MA as u64 * 255 / draw_ma;
    scale.min(255) as u8
}

/// Linear fade-out scale (0..=255): `255` at `elapsed_ms == 0`, `0` once
/// `elapsed_ms >= duration_ms`. Used by the frame watchdog to dim the strip
/// smoothly when the host stops sending frames.
pub fn fade_scale(elapsed_ms: u32, duration_ms: u32) -> u8 {
    if duration_ms == 0 || elapsed_ms >= duration_ms {
        return 0;
    }
    let left = duration_ms - elapsed_ms;
    (255 * left / duration_ms) as u8
}

// ---------------------------------------------------------------------------
// Colour pipeline
// ---------------------------------------------------------------------------

/// Per-channel gamma correction table: `lut[v] = round(255 * (v/255)^gamma)`.
///
/// `gamma_x100` outside `50..=500` is clamped to that range (the protocol
/// validates it on the wire). Built once per configuration change; the ESP32-C6
/// has no FPU, so the float maths happens only at build time.
pub fn gamma_lut(gamma_x100: u16) -> [u8; 256] {
    let gamma =
        (gamma_x100.clamp(StripConfig::MIN_GAMMA_X100, StripConfig::MAX_GAMMA_X100) as f32) / 100.0;
    let mut lut = [0u8; 256];
    for (v, out) in lut.iter_mut().enumerate() {
        let scaled = 255.0 * (v as f32 / 255.0).powf(gamma);
        *out = scaled.round().clamp(0.0, 255.0) as u8;
    }
    lut
}

/// Apply saturation (0..=200 %) around the BT.601 luma.
///
/// `100` leaves the colour unchanged, `0` turns it grey, values above `100`
/// overshoot and clamp at 255.
pub fn saturate(rgb: Rgb, saturation_pct: u8) -> Rgb {
    let saturation_pct = saturation_pct.min(StripConfig::MAX_SATURATION);
    let r = rgb.r as i32;
    let g = rgb.g as i32;
    let b = rgb.b as i32;
    let luma = (299 * r + 587 * g + 114 * b) / 1000;
    let factor = saturation_pct as i32;
    Rgb {
        r: saturate_channel(r, luma, factor),
        g: saturate_channel(g, luma, factor),
        b: saturate_channel(b, luma, factor),
    }
}

fn saturate_channel(value: i32, luma: i32, factor: i32) -> u8 {
    let delta = (value - luma) * factor / 100;
    (luma + delta).clamp(0, 255) as u8
}

/// Scale one channel by a percentage (`value * scale_pct / 100`).
pub fn scale_channel(value: u8, scale_pct: u8) -> u8 {
    let scale_pct = scale_pct.min(100);
    (value as u32 * scale_pct as u32 / 100) as u8
}

/// Per-strip colour pipeline: gamma → saturation → brightness/current scale.
///
/// Immutable once built from a `StripConfig`; reused for every frame of the
/// strip (the ESP32-C6 has no FPU and frames arrive at 30 FPS, so all the
/// per-pixel maths is table lookups and integer multiply/divide).
#[derive(Clone)]
pub struct Pipeline {
    gamma: [u8; 256],
    saturation_pct: u8,
}

impl Pipeline {
    /// Build from the wire configuration values.
    pub fn new(gamma_x100: u16, saturation_pct: u8) -> Self {
        Self {
            gamma: gamma_lut(gamma_x100),
            saturation_pct,
        }
    }

    /// Process one zone colour for the given brightness (0..=100) and current
    /// safety scale (0..=255).
    ///
    /// Brightness and the current scale are folded into a single division
    /// (`* br * cur / 25500`) to avoid double rounding.
    pub fn process(&self, rgb: Rgb, brightness_pct: u8, current_scale: u8) -> Rgb {
        let rgb = Rgb {
            r: self.gamma[rgb.r as usize],
            g: self.gamma[rgb.g as usize],
            b: self.gamma[rgb.b as usize],
        };
        let rgb = saturate(rgb, self.saturation_pct);
        let br = brightness_pct.min(100) as u32;
        let cur = current_scale as u32;
        let scale = |v: u8| (v as u32 * br * cur / 25_500) as u8;
        Rgb {
            r: scale(rgb.r),
            g: scale(rgb.g),
            b: scale(rgb.b),
        }
    }
}

/// Local colour alias so this crate stays readable without importing
/// `Rgb8` into every signature.
pub type Rgb = ambylight_protocol::Rgb8;

// ---------------------------------------------------------------------------
// NVS blob codec
// ---------------------------------------------------------------------------

/// Wire size of a persisted `StripConfig` blob: the `SetStripConfig` payload
/// layout verbatim, so storage and the wire can never drift apart.
pub const CONFIG_BLOB_LEN: usize = STRIP_STATUS_WIRE_LEN;

/// Encode a strip configuration into its 14-byte NVS blob.
pub fn config_to_blob(config: &StripConfig) -> [u8; CONFIG_BLOB_LEN] {
    let mut blob = [0u8; CONFIG_BLOB_LEN];
    blob[0] = config.strip_id;
    blob[1] = config.gpio;
    blob[2..6].copy_from_slice(&config.counts);
    blob[6..10].copy_from_slice(&config.chain);
    blob[10] = config.reverse_flags;
    blob[11..13].copy_from_slice(&config.gamma_x100.to_le_bytes());
    blob[13] = config.saturation;
    blob
}

/// Decode a stored strip configuration blob, validating the chain and numeric
/// ranges. Returns `None` for malformed or invalid blobs (treat as "not
/// stored" rather than booting with garbage).
pub fn config_from_blob(blob: &[u8]) -> Option<StripConfig> {
    if blob.len() != CONFIG_BLOB_LEN {
        return None;
    }
    let config = StripConfig {
        strip_id: blob[0],
        gpio: blob[1],
        counts: blob[2..6].try_into().ok()?,
        chain: blob[6..10].try_into().ok()?,
        reverse_flags: blob[10],
        gamma_x100: u16::from_le_bytes([blob[11], blob[12]]),
        saturation: blob[13],
    };
    config.is_valid().then_some(config)
}

// ---------------------------------------------------------------------------
// Button debouncing
// ---------------------------------------------------------------------------

/// Edge-counting debouncer fed with raw pin levels and a wall-clock
/// millisecond timestamp.
///
/// Active-low buttons read `true` when released. A press is reported once,
/// when the raw level has been stable-low for at least `debounce_ms`; the
/// next press requires a release first (which re-arms immediately).
#[derive(Clone, Copy, Debug)]
pub struct Debouncer {
    /// Current raw level (`true` = released).
    raw: bool,
    /// Wall-clock ms when `raw` last changed.
    since_ms: u32,
    /// Debounce window in ms (0 accepts immediately).
    debounce_ms: u16,
    /// Whether the current press has already been reported.
    reported: bool,
}

impl Debouncer {
    /// Create a debouncer that starts in the released state.
    pub fn new(debounce_ms: u16) -> Self {
        Self {
            raw: true,
            since_ms: 0,
            debounce_ms,
            reported: false,
        }
    }

    /// Feed the current raw level; returns `true` exactly once per accepted
    /// press.
    pub fn poll(&mut self, raw: bool, now_ms: u32) -> bool {
        if raw != self.raw {
            self.raw = raw;
            self.since_ms = now_ms;
        }
        if raw {
            // Released: re-arm for the next press.
            self.reported = false;
            return false;
        }
        if !self.reported && now_ms.wrapping_sub(self.since_ms) >= self.debounce_ms as u32 {
            self.reported = true;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ambylight_protocol::Rgb8;

    #[test]
    fn side_starts_follows_chain_order() {
        let counts = [10, 20, 30, 40];
        // Identity chain: top(0..10) right(10..30) bottom(30..60) left(60..100).
        assert_eq!(side_starts([0, 1, 2, 3], counts), [0, 10, 30, 60]);
        // Chain left,top,right,bottom: left(40 LEDs) occupies 0..40, then
        // top(10) at 40, right(20) at 50, bottom(30) at 70.
        assert_eq!(side_starts([3, 0, 1, 2], counts), [40, 50, 70, 0]);
        // Zero-count sides take no space but still get a start.
        assert_eq!(side_starts([0, 1, 2, 3], [10, 0, 30, 0]), [0, 10, 10, 40]);
    }

    #[test]
    fn side_starts_marks_uncovered_sides() {
        // Chain with an out-of-range entry: the invalid side is skipped, and
        // side 3 is never reached, so it stays uncovered.
        let starts = side_starts([0, 1, 2, 9], [5, 5, 20, 5]);
        assert_eq!(starts, [0, 5, 10, usize::MAX]);
    }

    #[test]
    fn wire_to_side_local_resolves_boundaries() {
        let counts = [10, 20, 0, 5];
        assert_eq!(wire_to_side_local(0, counts), Some((0, 0)));
        assert_eq!(wire_to_side_local(9, counts), Some((0, 9)));
        assert_eq!(wire_to_side_local(10, counts), Some((1, 0)));
        assert_eq!(wire_to_side_local(29, counts), Some((1, 19)));
        // Side 2 has zero LEDs: index 30 is already side 3.
        assert_eq!(wire_to_side_local(30, counts), Some((3, 0)));
        assert_eq!(wire_to_side_local(34, counts), Some((3, 4)));
        assert_eq!(wire_to_side_local(35, counts), None);
    }

    #[test]
    fn zone_for_led_is_identity_when_zones_eq_leds() {
        for leds in [1, 2, 7, 18, 64] {
            for led in 0..leds {
                assert_eq!(zone_for_led(led, leds, leds), led);
            }
        }
    }

    #[test]
    fn zone_for_led_upsamples_by_centres() {
        // 4 LEDs driven by 1 zone: every LED shows the single zone.
        for led in 0..4 {
            assert_eq!(zone_for_led(led, 4, 1), 0);
        }
        // 3 LEDs, 2 zones: LED 0..1 -> zone 0 (centres 0.166/0.5 -> floor),
        // LED 2 -> zone 1.
        assert_eq!(zone_for_led(0, 3, 2), 0);
        assert_eq!(zone_for_led(1, 3, 2), 1);
        assert_eq!(zone_for_led(2, 3, 2), 1);
        // Clamping: more LEDs than zones never reads past the last zone.
        assert_eq!(zone_for_led(100, 101, 2), 1);
        assert_eq!(zone_for_led(0, 0, 5), 0);
        assert_eq!(zone_for_led(0, 5, 0), 0);
    }

    #[test]
    fn physical_pos_applies_chain_and_reverse() {
        let counts = [10, 20, 30, 40];
        let identity = [0, 1, 2, 3];
        // No reverse: zone k of side s lands at start(s) + k.
        assert_eq!(physical_pos(0, 3, counts, identity, 0), Some(3));
        assert_eq!(physical_pos(1, 0, counts, identity, 0), Some(10));
        assert_eq!(physical_pos(3, 39, counts, identity, 0), Some(99));
        // Reverse left only: zone 0 of side 3 lands on the last LED.
        assert_eq!(physical_pos(3, 0, counts, identity, 1 << 3), Some(99));
        assert_eq!(physical_pos(3, 39, counts, identity, 1 << 3), Some(60));
        // Chain left,top,right,bottom: side 3 (40 LEDs) is laid out first, so
        // side 0 starts at 40.
        assert_eq!(physical_pos(0, 0, counts, [3, 0, 1, 2], 0), Some(40));
        // Out of range / uncovered.
        assert_eq!(physical_pos(4, 0, counts, identity, 0), None);
        assert_eq!(physical_pos(0, 10, counts, identity, 0), None);
        // Side 3 is never covered by this chain -> no physical position.
        assert_eq!(physical_pos(3, 0, counts, [0, 1, 2, 9], 0), None);
    }

    #[test]
    fn current_limit_scales_down_long_strips() {
        assert_eq!(current_limit_scale(0), 255);
        // 1..=7 LEDs stay at or near full scale (400 mA / 60 mA per LED).
        assert_eq!(current_limit_scale(1), 255);
        assert_eq!(current_limit_scale(7), 242);
        // 17 LEDs: exactly half the budget.
        assert_eq!(current_limit_scale(17), 100);
        // The protocol maximum.
        assert_eq!(current_limit_scale(192), 8);
        // Monotonically non-increasing.
        let mut prev = 255u8;
        for leds in 1..=192 {
            let scale = current_limit_scale(leds);
            assert!(scale <= prev);
            prev = scale;
        }
    }

    #[test]
    fn fade_scale_is_linear_and_saturates() {
        assert_eq!(fade_scale(0, 500), 255);
        assert_eq!(fade_scale(250, 500), 127);
        assert_eq!(fade_scale(500, 500), 0);
        assert_eq!(fade_scale(10_000, 500), 0);
        assert_eq!(fade_scale(10, 0), 0);
    }

    #[test]
    fn gamma_lut_identity_at_100_and_monotonic() {
        let identity = gamma_lut(100);
        for (v, &out) in identity.iter().enumerate() {
            assert_eq!(out, v as u8);
        }
        let gamma22 = gamma_lut(220);
        // Gamma > 1 darkens midtones, never brightens them.
        assert!(gamma22[64] < 64);
        assert!(gamma22[128] < 128);
        assert_eq!(gamma22[0], 0);
        assert_eq!(gamma22[255], 255);
        for v in 1..256 {
            assert!(gamma22[v] >= gamma22[v - 1]);
        }
        // Out-of-range gamma clamps instead of panicking.
        let _ = gamma_lut(0);
        let _ = gamma_lut(60_000);
    }

    #[test]
    fn saturate_handles_grey_overshoot_and_clamp() {
        let grey = Rgb8::new(100, 100, 100);
        // Luma 100; saturation 0 -> grey stays grey.
        assert_eq!(saturate(grey, 0), grey);
        // Saturation 100 is a no-op for any colour.
        assert_eq!(
            saturate(Rgb8::new(10, 200, 50), 100),
            Rgb8::new(10, 200, 50)
        );
        // Overshoot past 255 clamps.
        let overshoot = saturate(Rgb8::new(0, 0, 255), 200);
        assert_eq!(overshoot.b, 255);
        // Desaturation moves channels towards the luma.
        let desat = saturate(Rgb8::new(255, 0, 0), 50);
        assert!(desat.g > 0 && desat.b > 0);
        assert!(desat.r < 255);
    }

    #[test]
    fn scale_channel_percentages() {
        assert_eq!(scale_channel(200, 100), 200);
        assert_eq!(scale_channel(200, 50), 100);
        assert_eq!(scale_channel(200, 0), 0);
        assert_eq!(scale_channel(255, 33), 84);
        assert_eq!(scale_channel(10, 200), 10); // clamped to 100 %
    }

    #[test]
    fn pipeline_folds_brightness_and_current_scale() {
        let pipeline = Pipeline::new(100, 100); // identity gamma, no saturation change
        let white = Rgb8::new(255, 255, 255);
        // Full brightness, full current scale: unchanged.
        assert_eq!(pipeline.process(white, 100, 255), white);
        // Half brightness.
        assert_eq!(pipeline.process(white, 50, 255), Rgb8::new(127, 127, 127));
        // Half current scale on top.
        assert_eq!(pipeline.process(white, 100, 128), Rgb8::new(128, 128, 128));
        // Both: 50 % brightness * 50 % current = 25 %.
        assert_eq!(pipeline.process(white, 50, 128), Rgb8::new(64, 64, 64));
    }

    #[test]
    fn config_blob_round_trips() {
        let config = StripConfig {
            strip_id: 1,
            gpio: 4,
            counts: [32, 18, 32, 0],
            chain: [3, 0, 1, 2],
            reverse_flags: 0b0101,
            gamma_x100: 220,
            saturation: 100,
        };
        let blob = config_to_blob(&config);
        assert_eq!(blob.len(), 14);
        assert_eq!(config_from_blob(&blob), Some(config));
    }

    #[test]
    fn config_blob_rejects_garbage() {
        assert_eq!(config_from_blob(&[]), None);
        assert_eq!(config_from_blob(&[0; 13]), None);
        assert_eq!(config_from_blob(&[0; 15]), None);
        // Wrong chain: not a permutation.
        let mut blob = config_to_blob(&StripConfig::default());
        blob[6] = 0;
        blob[7] = 0;
        assert_eq!(config_from_blob(&blob), None);
        // Gamma out of range.
        let mut blob = config_to_blob(&StripConfig::default());
        blob[11] = 0;
        assert_eq!(config_from_blob(&blob), None);
    }

    #[test]
    fn debouncer_reports_one_press_per_click() {
        let mut d = Debouncer::new(30);
        // Released the whole time: nothing.
        for t in (0..100).step_by(10) {
            assert!(!d.poll(true, t));
        }
        // Bounce: short lows must not trigger.
        assert!(!d.poll(false, 100)); // raw goes low at 100, window starts
        assert!(!d.poll(false, 110)); // still bouncing (10 ms < 30)
        assert!(!d.poll(true, 115)); // released again
        assert!(!d.poll(false, 120)); // new bounce
        assert!(!d.poll(false, 140)); // 20 ms < 30 since 120
        assert!(d.poll(false, 151)); // 31 ms stable -> press accepted
        assert!(!d.poll(false, 160)); // no repeat while held
                                      // Release re-arms.
        assert!(!d.poll(true, 200));
        assert!(!d.poll(false, 210));
        assert!(d.poll(false, 245));
    }

    #[test]
    fn debouncer_zero_debounce_accepts_immediately() {
        let mut d = Debouncer::new(0);
        assert!(d.poll(false, 0));
        assert!(!d.poll(false, 1));
        assert!(!d.poll(true, 2));
        assert!(d.poll(false, 3));
    }
}
