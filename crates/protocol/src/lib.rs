//! Wire protocol v2 shared between the Ambylight host daemon and ESP32 firmware.
//!
//! This crate is `no_std` and allocation-free so it can be linked into the
//! firmware crate without pulling in `std`-only dependencies.
//!
//! Frame layout (little-endian):
//!
//! ```text
//! magic(2) | version(1) | type(1) | seq(2) | payload_len(2) | payload | crc16(2)
//! ```
//!
//! CRC-16/CCITT-FALSE covers the whole frame before the CRC field (magic
//! included). Payloads are documented in `docs/protocol-v2.md`.
//!
//! Protocol v1 is incompatible; its codec lives in the `v1` test-only module
//! and is kept for reference and regression tests.

#![no_std]
#![forbid(unsafe_code)]

use core::fmt;

/// Two-byte frame magic used for stream resynchronisation ("AL").
pub const MAGIC: [u8; 2] = *b"AL";

/// Protocol version implemented by this crate.
pub const VERSION: u8 = 2;

/// Size of the fixed frame header in bytes.
pub const HEADER_LEN: usize = 8;

/// Size of the trailing CRC16 in bytes.
pub const CRC_LEN: usize = 2;

/// Maximum payload size in bytes.
pub const MAX_PAYLOAD: usize = 1024;

/// Maximum wire size of one frame.
pub const MAX_FRAME_LEN: usize = HEADER_LEN + MAX_PAYLOAD + CRC_LEN;

/// Maximum zones (LEDs) on one side.
pub const MAX_ZONES_PER_SIDE: usize = 64;

/// Maximum zones (LEDs) across all four sides.
pub const MAX_TOTAL_ZONES: usize = 192;

/// Maximum number of LED strips the firmware supports (ESP32-C6 RMT limit).
pub const MAX_STRIPS: usize = 2;

/// Maximum number of buttons the firmware accepts in one `SetButtons` payload.
pub const MAX_BUTTONS: usize = 8;

/// `strip_id` value meaning "all strips"; only valid for `GetStatus`/`SetMode`.
pub const ALL_STRIPS: u8 = 0xFF;

/// Side indices used in `counts`, `chain` and reverse flags everywhere.
pub const SIDE_TOP: usize = 0;
pub const SIDE_RIGHT: usize = 1;
pub const SIDE_BOTTOM: usize = 2;
pub const SIDE_LEFT: usize = 3;

/// Wire message type identifiers.
pub mod kind {
    pub const FRAME: u8 = 1;
    pub const SET_BRIGHTNESS: u8 = 2;
    pub const SET_STRIP_CONFIG: u8 = 3;
    pub const GET_STATUS: u8 = 4;
    pub const ACK: u8 = 5;
    pub const NACK: u8 = 6;
    pub const SET_MODE: u8 = 7;
    pub const BUTTON_EVENT: u8 = 8;
    pub const SET_DISPLAY: u8 = 9;
    pub const HELLO: u8 = 10;
    pub const HELLO_ACK: u8 = 11;
    pub const SET_BUTTONS: u8 = 12;
}

/// Mode registry ids (`SetMode.mode_id`).
pub mod mode {
    /// Ambilight: per-frame zones from the host, no TLV parameters.
    pub const AMBI_LIGHT: u8 = 1;
    /// Static colour: one `0x01` TLV with 3 RGB bytes.
    pub const STATIC: u8 = 2;
    /// Strips off: no TLV parameters.
    pub const OFF: u8 = 3;
}

/// TLV parameter tags recognised by the mode registry.
pub mod mode_tag {
    /// Static colour: 3 bytes, `R G B`.
    pub const COLOR: u8 = 0x01;
}

/// Display model ids (`SetDisplay.model_id`).
pub mod display {
    /// No display attached.
    pub const NONE: u8 = 0;
    /// Sitronix ST7789 SPI panel (170x320 or 240x320).
    pub const ST7789: u8 = 1;
}

/// Button action ids (`ButtonEvent.action_id`).
pub mod action {
    pub const NEXT_MODE: u8 = 0x01;
    pub const PREV_MODE: u8 = 0x02;
    /// Apply the mode configured for this button on the host.
    pub const MODE: u8 = 0x03;
    pub const BRIGHTNESS_UP: u8 = 0x04;
    pub const BRIGHTNESS_DOWN: u8 = 0x05;
    pub const TOGGLE: u8 = 0x06;
    pub const OFF: u8 = 0x07;
}

/// 8-bit RGB colour as transmitted over the wire.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rgb8 {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb8 {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

/// Errors that can occur while encoding, decoding or streaming frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtocolError {
    BufferTooSmall,
    InvalidMagic,
    UnsupportedVersion(u8),
    CrcMismatch,
    PayloadTooLarge(usize),
    Truncated,
    LengthMismatch,
    InvalidType(u8),
    InvalidPayload,
    TooManyZones,
    InvalidBrightness(u8),
    InvalidChain,
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BufferTooSmall => f.write_str("output buffer is too small"),
            Self::InvalidMagic => f.write_str("invalid frame magic"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported protocol version {v}"),
            Self::CrcMismatch => f.write_str("frame CRC mismatch"),
            Self::PayloadTooLarge(n) => write!(f, "payload length {n} exceeds maximum"),
            Self::Truncated => f.write_str("frame is truncated"),
            Self::LengthMismatch => f.write_str("frame length does not match header"),
            Self::InvalidType(t) => write!(f, "unknown message type {t}"),
            Self::InvalidPayload => f.write_str("invalid message payload"),
            Self::TooManyZones => f.write_str("zone counts exceed protocol limits"),
            Self::InvalidBrightness(v) => write!(f, "brightness {v} exceeds 100"),
            Self::InvalidChain => f.write_str("chain is not a permutation of the four sides"),
        }
    }
}

/// Single-byte Nack error codes (ESP → host).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NackCode(pub u8);

impl NackCode {
    pub const PROTOCOL_VERSION: Self = Self(1);
    pub const CRC_ERROR: Self = Self(2);
    pub const INVALID_LENGTH: Self = Self(3);
    pub const UNKNOWN_TYPE: Self = Self(4);
    pub const INVALID_PAYLOAD: Self = Self(5);
    pub const UNSUPPORTED: Self = Self(6);
    pub const UNSUPPORTED_MODEL: Self = Self(7);
    pub const UNKNOWN_STRIP: Self = Self(8);
    pub const INVALID_CHAIN: Self = Self(9);
    pub const MODE_NOT_SUPPORTED: Self = Self(10);
}

/// Full configuration of one LED strip (`SetStripConfig`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StripConfig {
    pub strip_id: u8,
    pub gpio: u8,
    /// LED count per side, indexed `[top, right, bottom, left]`.
    pub counts: [u8; 4],
    /// `chain[i]` is the side index occupying position `i` in the physical
    /// chain; must be a permutation of `{0,1,2,3}` without repeats.
    pub chain: [u8; 4],
    /// Bit 0 `reverse_top`, 1 `reverse_right`, 2 `reverse_bottom`,
    /// 3 `reverse_left`; bits 4..7 must be zero.
    pub reverse_flags: u8,
    /// Gamma multiplied by 100 (220 = 2.20), range 50..=500.
    pub gamma_x100: u16,
    /// Saturation percentage, 0..=200.
    pub saturation: u8,
}

impl Default for StripConfig {
    fn default() -> Self {
        Self {
            strip_id: 0,
            gpio: 0,
            counts: [0; 4],
            chain: [
                SIDE_TOP as u8,
                SIDE_RIGHT as u8,
                SIDE_BOTTOM as u8,
                SIDE_LEFT as u8,
            ],
            reverse_flags: 0,
            gamma_x100: 220,
            saturation: 100,
        }
    }
}

impl StripConfig {
    pub const MIN_GAMMA_X100: u16 = 50;
    pub const MAX_GAMMA_X100: u16 = 500;
    pub const MAX_SATURATION: u8 = 200;
    /// Reverse flags live in the low four bits only.
    pub const REVERSE_FLAGS_MASK: u8 = 0x0F;

    /// Reverse flag of the given side.
    pub const fn reverse(&self, side: usize) -> bool {
        side < 4 && self.reverse_flags & (1 << side) != 0
    }

    /// Validate counts, chain and numeric ranges (strip id checked separately).
    pub fn is_valid(&self) -> bool {
        validate_counts(self.counts).is_ok()
            && is_chain_valid(self.chain)
            && self.reverse_flags <= Self::REVERSE_FLAGS_MASK
            && self.gamma_x100 >= Self::MIN_GAMMA_X100
            && self.gamma_x100 <= Self::MAX_GAMMA_X100
            && self.saturation <= Self::MAX_SATURATION
    }
}

/// Per-side colour zones for one strip frame (`Frame`).
///
/// `counts` is ordered `[top, right, bottom, left]`; pixels follow the same
/// order, side by side. `brightness` is an optional instant override in
/// 0..=100.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameZones {
    pub strip_id: u8,
    pub counts: [u8; 4],
    pub brightness: Option<u8>,
    pub pixels: [Rgb8; MAX_TOTAL_ZONES],
    pub len: usize,
}

impl Default for FrameZones {
    fn default() -> Self {
        Self {
            strip_id: 0,
            counts: [0; 4],
            brightness: None,
            pixels: [Rgb8::default(); MAX_TOTAL_ZONES],
            len: 0,
        }
    }
}

impl FrameZones {
    /// Create an empty frame for a strip with the given per-side zone counts.
    pub fn with_counts(strip_id: u8, counts: [u8; 4]) -> Result<Self, ProtocolError> {
        let len = validate_counts(counts)?;
        Ok(Self {
            strip_id,
            counts,
            len,
            ..Self::default()
        })
    }

    /// Reconfigure counts, clearing the pixels to black.
    pub fn reset(&mut self, counts: [u8; 4]) -> Result<(), ProtocolError> {
        let len = validate_counts(counts)?;
        self.counts = counts;
        self.len = len;
        self.pixels[..len].fill(Rgb8::default());
        Ok(())
    }

    /// Total number of zones in the frame.
    pub const fn total(&self) -> usize {
        self.len
    }

    /// Payload size on the wire for this frame.
    pub const fn wire_len(&self) -> usize {
        5 + self.len * 3 + (self.brightness.is_some() as usize)
    }

    /// Borrow the active pixel slice.
    pub fn pixels(&self) -> &[Rgb8] {
        &self.pixels[..self.len]
    }

    /// Mutable access to the active pixel slice.
    pub fn pixels_mut(&mut self) -> &mut [Rgb8] {
        &mut self.pixels[..self.len]
    }

    /// Start offset of a side inside the flat pixel array.
    pub fn side_offset(&self, side: usize) -> usize {
        let mut offset = 0;
        let count = side.min(4);
        for &n in &self.counts[..count] {
            offset += n as usize;
        }
        offset
    }

    /// Read the colour of a zone on the given side.
    pub fn zone(&self, side: usize, index: usize) -> Option<Rgb8> {
        if side >= 4 || index >= self.counts[side] as usize {
            return None;
        }
        let offset = self.side_offset(side) + index;
        self.pixels.get(offset).copied()
    }

    /// Set the colour of a zone on the given side.
    pub fn set_zone(&mut self, side: usize, index: usize, color: Rgb8) -> bool {
        if side >= 4 || index >= self.counts[side] as usize {
            return false;
        }
        let offset = self.side_offset(side) + index;
        if offset >= self.len {
            return false;
        }
        self.pixels[offset] = color;
        true
    }
}

/// One strip status record inside an `Ack` payload.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StripStatus {
    pub strip_id: u8,
    pub mode_id: u8,
    pub brightness: u8,
    pub counts: [u8; 4],
    pub chain: [u8; 4],
    pub reverse_flags: u8,
}

/// Wire size of one status record in bytes.
pub const STRIP_STATUS_WIRE_LEN: usize = 14;

/// Sequence of strip status records (`Ack` payload for `GetStatus`).
#[derive(Clone, Copy, Debug)]
pub struct StatusReport {
    pub entries: [StripStatus; MAX_STRIPS],
    pub len: u8,
}

impl Default for StatusReport {
    fn default() -> Self {
        Self {
            entries: [StripStatus::default(); MAX_STRIPS],
            len: 0,
        }
    }
}

impl StatusReport {
    /// Borrow the populated entries.
    pub fn entries(&self) -> &[StripStatus] {
        &self.entries[..self.len as usize]
    }
}

impl PartialEq for StatusReport {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len
            && self.entries[..self.len as usize] == other.entries[..other.len as usize]
    }
}

impl Eq for StatusReport {}

/// One TLV parameter (`SetMode`/`SetDisplay` parameter lists).
///
/// `value` is padded with zeros beyond `len`; comparison only looks at the
/// first `len` bytes.
#[derive(Clone, Copy, Debug)]
pub struct Tlv {
    pub tag: u8,
    pub len: u8,
    pub value: [u8; MAX_TLV_LEN],
}

/// Maximum number of TLV entries per parameter list.
pub const MAX_TLVS: usize = 4;

/// Maximum value length of a TLV entry.
pub const MAX_TLV_LEN: usize = 8;

impl Default for Tlv {
    fn default() -> Self {
        Self {
            tag: 0,
            len: 0,
            value: [0; MAX_TLV_LEN],
        }
    }
}

impl Tlv {
    /// TLV entry with the given value bytes (must fit into [`MAX_TLV_LEN`]).
    pub fn new(tag: u8, value: &[u8]) -> Result<Self, ProtocolError> {
        if value.len() > MAX_TLV_LEN {
            return Err(ProtocolError::InvalidPayload);
        }
        let mut tlv = Self {
            tag,
            len: value.len() as u8,
            value: [0; MAX_TLV_LEN],
        };
        tlv.value[..value.len()].copy_from_slice(value);
        Ok(tlv)
    }

    /// Static colour TLV (`mode_tag::COLOR`).
    pub fn color(rgb: Rgb8) -> Self {
        Self {
            tag: mode_tag::COLOR,
            len: 3,
            value: [rgb.r, rgb.g, rgb.b, 0, 0, 0, 0, 0],
        }
    }

    /// Value bytes as a slice.
    pub fn value_slice(&self) -> &[u8] {
        &self.value[..self.len as usize]
    }

    /// Interpret this TLV as a static colour (tag `0x01`, len 3).
    pub fn as_color(&self) -> Option<Rgb8> {
        if self.tag == mode_tag::COLOR && self.len == 3 {
            Some(Rgb8::new(self.value[0], self.value[1], self.value[2]))
        } else {
            None
        }
    }
}

impl PartialEq for Tlv {
    fn eq(&self, other: &Self) -> bool {
        self.tag == other.tag && self.len == other.len && self.value_slice() == other.value_slice()
    }
}

impl Eq for Tlv {}

/// Bounded list of TLV parameters.
#[derive(Clone, Copy, Debug)]
pub struct TlvList {
    pub items: [Tlv; MAX_TLVS],
    pub len: u8,
}

impl Default for TlvList {
    fn default() -> Self {
        Self {
            items: [Tlv::default(); MAX_TLVS],
            len: 0,
        }
    }
}

impl TlvList {
    /// Borrow the populated entries.
    pub fn as_slice(&self) -> &[Tlv] {
        &self.items[..self.len as usize]
    }

    /// Append an entry; errors when the list is full or the value too long.
    pub fn push(&mut self, tlv: Tlv) -> Result<(), ProtocolError> {
        if self.len as usize >= MAX_TLVS {
            return Err(ProtocolError::InvalidPayload);
        }
        self.items[self.len as usize] = tlv;
        self.len += 1;
        Ok(())
    }

    /// Find the first entry with the given tag.
    pub fn find(&self, tag: u8) -> Option<&Tlv> {
        self.as_slice().iter().find(|tlv| tlv.tag == tag)
    }

    /// Total wire size of the TLV block (tag + len + value per entry).
    pub const fn wire_len(&self) -> usize {
        let mut total = 0;
        let mut i = 0;
        while i < self.len as usize {
            total += 2 + self.items[i].len as usize;
            i += 1;
        }
        total
    }
}

impl PartialEq for TlvList {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && self.as_slice() == other.as_slice()
    }
}

impl Eq for TlvList {}

/// Set one strip (or all) to a mode with TLV parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetMode {
    /// `ALL_STRIPS` (0xFF) applies the mode to every strip.
    pub strip_id: u8,
    pub mode_id: u8,
    pub params: TlvList,
}

/// One button slot in a `SetButtons` payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ButtonSpec {
    /// GPIO the button is wired to (input with pull-up, active low).
    pub gpio: u8,
    /// One of the [`action`] ids.
    pub action_id: u8,
    /// Target strip; `ALL_STRIPS` means all strips.
    pub strip_id: u8,
    /// Debounce window in milliseconds (20..=50 on the host).
    pub debounce_ms: u16,
}

/// Button configuration pushed from the host to the firmware.
///
/// Sent after `HelloAck` and whenever the host button configuration changes,
/// so the firmware can debounce presses and apply supported actions locally
/// before reporting the resulting [`ButtonEvent`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetButtons {
    /// Number of valid entries in [`Self::buttons`].
    pub count: u8,
    pub buttons: [ButtonSpec; MAX_BUTTONS],
}

impl SetButtons {
    /// Wire size of one button entry: gpio, action, strip, debounce (u16 LE).
    pub const ENTRY_LEN: usize = 5;

    /// Borrow the configured entries.
    ///
    /// `count` above [`MAX_BUTTONS`] is clamped; producers must validate
    /// (decoding does), this only keeps the accessor panic-free.
    pub fn entries(&self) -> &[ButtonSpec] {
        let count = if self.count > MAX_BUTTONS as u8 {
            MAX_BUTTONS as u8
        } else {
            self.count
        };
        &self.buttons[..count as usize]
    }
}

/// Button press reported by the firmware.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ButtonEvent {
    /// Index of the button in the host configuration.
    pub button_id: u8,
    /// One of the [`action`] ids.
    pub action_id: u8,
    /// Target strip from the button config; `ALL_STRIPS` means all.
    pub strip_id: u8,
}

/// Display configuration (`SetDisplay`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetDisplay {
    /// One of the [`display`] model ids.
    pub model_id: u8,
    pub width: u16,
    pub height: u16,
    /// Model-specific parameters; empty for every registered model.
    pub params: TlvList,
}

/// Maximum number of display models announced by `Hello`.
pub const MAX_DISPLAY_MODELS: usize = 4;

/// Firmware capabilities announced on connection (`Hello`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hello {
    pub proto_version: u8,
    pub fw_major: u8,
    pub fw_minor: u8,
    pub fw_patch: u8,
    pub max_strips: u8,
    pub max_leds: u16,
    pub display_model_count: u8,
    pub display_models: [u8; MAX_DISPLAY_MODELS],
    pub button_count: u8,
}

/// Host acknowledgement of `Hello` with the chosen limits.
///
/// `display_model` `0xFF` means "no display"; `max_strips` is the number of
/// strips the host will use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HelloAck {
    pub proto_version: u8,
    pub display_model: u8,
    pub max_strips: u8,
}

/// Decoded protocol message.
///
/// `Message` is intentionally stack-allocated (`no_std`, no heap); the frame
/// variant is larger than the command variants by design.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message {
    Frame(FrameZones),
    SetBrightness {
        strip_id: u8,
        brightness: u8,
    },
    SetStripConfig(StripConfig),
    /// `GetStatus` for one strip or `ALL_STRIPS`.
    GetStatus(u8),
    /// Empty payload: command acknowledgement (echo of `seq`).
    /// Payload with status records: answer to `GetStatus`.
    Ack(Option<StatusReport>),
    Nack(NackCode),
    SetMode(SetMode),
    ButtonEvent(ButtonEvent),
    SetDisplay(SetDisplay),
    Hello(Hello),
    HelloAck(HelloAck),
    /// Button configuration for the firmware (`kind::SET_BUTTONS`).
    SetButtons(SetButtons),
}

impl Message {
    /// Wire type identifier of this message.
    pub const fn kind(&self) -> u8 {
        match self {
            Self::Frame(_) => kind::FRAME,
            Self::SetBrightness { .. } => kind::SET_BRIGHTNESS,
            Self::SetStripConfig(_) => kind::SET_STRIP_CONFIG,
            Self::GetStatus(_) => kind::GET_STATUS,
            Self::Ack(_) => kind::ACK,
            Self::Nack(_) => kind::NACK,
            Self::SetMode(_) => kind::SET_MODE,
            Self::ButtonEvent(_) => kind::BUTTON_EVENT,
            Self::SetDisplay(_) => kind::SET_DISPLAY,
            Self::Hello(_) => kind::HELLO,
            Self::HelloAck(_) => kind::HELLO_ACK,
            Self::SetButtons(_) => kind::SET_BUTTONS,
        }
    }
}

/// Compute CRC-16/CCITT-FALSE (poly 0x1021, init 0xFFFF, no reflection).
pub fn crc16_ccitt(data: &[u8]) -> u16 {
    crc16_ccitt_update(0xFFFF, data)
}

/// Incremental CRC-16/CCITT-FALSE update.
pub fn crc16_ccitt_update(mut crc: u16, data: &[u8]) -> u16 {
    for &byte in data {
        crc ^= (byte as u16) << 8;
        for _ in 0..8 {
            if crc & 0x8000 != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// Validate per-side zone counts; returns the total zone count.
fn validate_counts(counts: [u8; 4]) -> Result<usize, ProtocolError> {
    let mut total = 0usize;
    for &count in &counts {
        if count as usize > MAX_ZONES_PER_SIDE {
            return Err(ProtocolError::TooManyZones);
        }
        total += count as usize;
    }
    if total > MAX_TOTAL_ZONES {
        return Err(ProtocolError::TooManyZones);
    }
    Ok(total)
}

/// Check that `chain` is a permutation of the four side indices.
pub fn is_chain_valid(chain: [u8; 4]) -> bool {
    let mut seen = 0u8;
    for &side in &chain {
        if side > 3 {
            return false;
        }
        let bit = 1 << side;
        if seen & bit != 0 {
            return false;
        }
        seen |= bit;
    }
    seen == 0x0F
}

/// Validate a strip configuration message.
fn validate_strip_config(config: &StripConfig) -> Result<(), ProtocolError> {
    if config.strip_id == ALL_STRIPS {
        return Err(ProtocolError::InvalidPayload);
    }
    validate_counts(config.counts)?;
    if !is_chain_valid(config.chain) {
        return Err(ProtocolError::InvalidChain);
    }
    if config.reverse_flags > StripConfig::REVERSE_FLAGS_MASK {
        return Err(ProtocolError::InvalidPayload);
    }
    if !(StripConfig::MIN_GAMMA_X100..=StripConfig::MAX_GAMMA_X100).contains(&config.gamma_x100) {
        return Err(ProtocolError::InvalidPayload);
    }
    if config.saturation > StripConfig::MAX_SATURATION {
        return Err(ProtocolError::InvalidPayload);
    }
    Ok(())
}

/// Validate TLV parameters against the mode registry rules.
fn validate_mode_params(mode_id: u8, params: &TlvList) -> Result<(), ProtocolError> {
    match mode_id {
        mode::AMBI_LIGHT | mode::OFF => {
            if params.len != 0 {
                return Err(ProtocolError::InvalidPayload);
            }
        }
        mode::STATIC => match params.find(mode_tag::COLOR).and_then(Tlv::as_color) {
            Some(_) => (),
            None => return Err(ProtocolError::InvalidPayload),
        },
        // Vendor/extension modes (0x80+ and unknown ids): free-form TLVs.
        _ => {}
    }
    Ok(())
}

/// Validate one status record.
fn validate_status(record: &StripStatus) -> Result<(), ProtocolError> {
    if record.brightness > 100 {
        return Err(ProtocolError::InvalidBrightness(record.brightness));
    }
    validate_counts(record.counts)?;
    if !is_chain_valid(record.chain) {
        return Err(ProtocolError::InvalidChain);
    }
    if record.reverse_flags > StripConfig::REVERSE_FLAGS_MASK {
        return Err(ProtocolError::InvalidPayload);
    }
    Ok(())
}

/// Validate a `SetButtons` payload: entry count and per-entry action ids.
fn validate_set_buttons(set: &SetButtons) -> Result<(), ProtocolError> {
    if set.count as usize > MAX_BUTTONS {
        return Err(ProtocolError::InvalidPayload);
    }
    for spec in set.entries() {
        if !action_is_registered(spec.action_id) {
            return Err(ProtocolError::InvalidPayload);
        }
    }
    Ok(())
}

/// Whether `id` is one of the registered button action ids.
fn action_is_registered(id: u8) -> bool {
    (action::NEXT_MODE..=action::OFF).contains(&id)
}

/// Wire payload size of a message, including validation.
fn payload_len(msg: &Message) -> Result<usize, ProtocolError> {
    match msg {
        Message::Frame(frame) => {
            if frame.strip_id == ALL_STRIPS {
                return Err(ProtocolError::InvalidPayload);
            }
            let total = validate_counts(frame.counts)?;
            if frame.len != total {
                return Err(ProtocolError::InvalidPayload);
            }
            if frame.len > MAX_TOTAL_ZONES {
                return Err(ProtocolError::TooManyZones);
            }
            if let Some(brightness) = frame.brightness {
                if brightness > 100 {
                    return Err(ProtocolError::InvalidBrightness(brightness));
                }
            }
            Ok(frame.wire_len())
        }
        Message::SetBrightness {
            strip_id,
            brightness,
        } => {
            if *strip_id == ALL_STRIPS {
                return Err(ProtocolError::InvalidPayload);
            }
            if *brightness > 100 {
                return Err(ProtocolError::InvalidBrightness(*brightness));
            }
            Ok(2)
        }
        Message::SetStripConfig(config) => {
            validate_strip_config(config)?;
            Ok(14)
        }
        Message::GetStatus(_) => Ok(1),
        Message::Ack(None) => Ok(0),
        Message::Ack(Some(report)) => {
            if report.len as usize > MAX_STRIPS {
                return Err(ProtocolError::InvalidPayload);
            }
            for record in report.entries() {
                validate_status(record)?;
            }
            Ok(STRIP_STATUS_WIRE_LEN * report.len as usize)
        }
        Message::Nack(_) => Ok(1),
        Message::SetMode(mode) => {
            validate_mode_params(mode.mode_id, &mode.params)?;
            Ok(2 + mode.params.wire_len())
        }
        Message::ButtonEvent(_) => Ok(3),
        Message::SetDisplay(display) => Ok(5 + display.params.wire_len()),
        Message::Hello(hello) => {
            if hello.display_model_count as usize > MAX_DISPLAY_MODELS {
                return Err(ProtocolError::InvalidPayload);
            }
            Ok(9 + hello.display_model_count as usize)
        }
        Message::HelloAck(_) => Ok(3),
        Message::SetButtons(set) => {
            validate_set_buttons(set)?;
            Ok(1 + SetButtons::ENTRY_LEN * set.count as usize)
        }
    }
}

fn encode_payload(msg: &Message, out: &mut [u8]) -> Result<usize, ProtocolError> {
    match msg {
        Message::Frame(frame) => {
            let payload_len = frame.wire_len();
            if out.len() < payload_len {
                return Err(ProtocolError::BufferTooSmall);
            }
            out[0] = frame.strip_id;
            out[1..5].copy_from_slice(&frame.counts);
            let mut pos = 5;
            for color in frame.pixels() {
                out[pos] = color.r;
                out[pos + 1] = color.g;
                out[pos + 2] = color.b;
                pos += 3;
            }
            if let Some(brightness) = frame.brightness {
                out[pos] = brightness;
                pos += 1;
            }
            Ok(pos)
        }
        Message::SetBrightness {
            strip_id,
            brightness,
        } => {
            if out.len() < 2 {
                return Err(ProtocolError::BufferTooSmall);
            }
            out[0] = *strip_id;
            out[1] = *brightness;
            Ok(2)
        }
        Message::SetStripConfig(config) => {
            if out.len() < 14 {
                return Err(ProtocolError::BufferTooSmall);
            }
            out[0] = config.strip_id;
            out[1] = config.gpio;
            out[2..6].copy_from_slice(&config.counts);
            out[6..10].copy_from_slice(&config.chain);
            out[10] = config.reverse_flags;
            out[11..13].copy_from_slice(&config.gamma_x100.to_le_bytes());
            out[13] = config.saturation;
            Ok(14)
        }
        Message::GetStatus(strip_id) => {
            if out.is_empty() {
                return Err(ProtocolError::BufferTooSmall);
            }
            out[0] = *strip_id;
            Ok(1)
        }
        Message::Ack(None) => Ok(0),
        Message::Ack(Some(report)) => {
            let len = STRIP_STATUS_WIRE_LEN * report.len as usize;
            if out.len() < len {
                return Err(ProtocolError::BufferTooSmall);
            }
            for (i, record) in report.entries().iter().enumerate() {
                let base = i * STRIP_STATUS_WIRE_LEN;
                out[base] = record.strip_id;
                out[base + 1] = record.mode_id;
                out[base + 2] = record.brightness;
                out[base + 3..base + 7].copy_from_slice(&record.counts);
                out[base + 7..base + 11].copy_from_slice(&record.chain);
                out[base + 11] = record.reverse_flags;
            }
            Ok(len)
        }
        Message::Nack(code) => {
            if out.is_empty() {
                return Err(ProtocolError::BufferTooSmall);
            }
            out[0] = code.0;
            Ok(1)
        }
        Message::SetMode(mode) => {
            let len = 2 + mode.params.wire_len();
            if out.len() < len {
                return Err(ProtocolError::BufferTooSmall);
            }
            out[0] = mode.strip_id;
            out[1] = mode.mode_id;
            let mut pos = 2;
            for tlv in mode.params.as_slice() {
                out[pos] = tlv.tag;
                out[pos + 1] = tlv.len;
                out[pos + 2..pos + 2 + tlv.len as usize].copy_from_slice(tlv.value_slice());
                pos += 2 + tlv.len as usize;
            }
            Ok(pos)
        }
        Message::ButtonEvent(event) => {
            if out.len() < 3 {
                return Err(ProtocolError::BufferTooSmall);
            }
            out[0] = event.button_id;
            out[1] = event.action_id;
            out[2] = event.strip_id;
            Ok(3)
        }
        Message::SetDisplay(display) => {
            let len = 5 + display.params.wire_len();
            if out.len() < len {
                return Err(ProtocolError::BufferTooSmall);
            }
            out[0] = display.model_id;
            out[1..3].copy_from_slice(&display.width.to_le_bytes());
            out[3..5].copy_from_slice(&display.height.to_le_bytes());
            let mut pos = 5;
            for tlv in display.params.as_slice() {
                out[pos] = tlv.tag;
                out[pos + 1] = tlv.len;
                out[pos + 2..pos + 2 + tlv.len as usize].copy_from_slice(tlv.value_slice());
                pos += 2 + tlv.len as usize;
            }
            Ok(pos)
        }
        Message::Hello(hello) => {
            let len = 9 + hello.display_model_count as usize;
            if out.len() < len {
                return Err(ProtocolError::BufferTooSmall);
            }
            out[0] = hello.proto_version;
            out[1] = hello.fw_major;
            out[2] = hello.fw_minor;
            out[3] = hello.fw_patch;
            out[4] = hello.max_strips;
            out[5..7].copy_from_slice(&hello.max_leds.to_le_bytes());
            out[7] = hello.display_model_count;
            out[8..8 + hello.display_model_count as usize]
                .copy_from_slice(&hello.display_models[..hello.display_model_count as usize]);
            out[8 + hello.display_model_count as usize] = hello.button_count;
            Ok(len)
        }
        Message::HelloAck(ack) => {
            if out.len() < 3 {
                return Err(ProtocolError::BufferTooSmall);
            }
            out[0] = ack.proto_version;
            out[1] = ack.display_model;
            out[2] = ack.max_strips;
            Ok(3)
        }
        Message::SetButtons(set) => {
            validate_set_buttons(set)?;
            let len = 1 + SetButtons::ENTRY_LEN * set.count as usize;
            if out.len() < len {
                return Err(ProtocolError::BufferTooSmall);
            }
            out[0] = set.count;
            let mut pos = 1;
            for spec in set.entries() {
                out[pos] = spec.gpio;
                out[pos + 1] = spec.action_id;
                out[pos + 2] = spec.strip_id;
                out[pos + 3..pos + 5].copy_from_slice(&spec.debounce_ms.to_le_bytes());
                pos += SetButtons::ENTRY_LEN;
            }
            Ok(len)
        }
    }
}

fn decode_tlv(payload: &[u8], pos: &mut usize) -> Result<Tlv, ProtocolError> {
    if *pos + 2 > payload.len() {
        return Err(ProtocolError::InvalidPayload);
    }
    let tag = payload[*pos];
    let len = payload[*pos + 1];
    *pos += 2;
    if *pos + len as usize > payload.len() {
        return Err(ProtocolError::InvalidPayload);
    }
    if len as usize > MAX_TLV_LEN {
        return Err(ProtocolError::InvalidPayload);
    }
    let mut tlv = Tlv {
        tag,
        len,
        value: [0; MAX_TLV_LEN],
    };
    tlv.value[..len as usize].copy_from_slice(&payload[*pos..*pos + len as usize]);
    *pos += len as usize;
    Ok(tlv)
}

fn decode_payload(kind_id: u8, payload: &[u8]) -> Result<Message, ProtocolError> {
    match kind_id {
        kind::FRAME => {
            if payload.len() < 5 {
                return Err(ProtocolError::InvalidPayload);
            }
            let strip_id = payload[0];
            if strip_id == ALL_STRIPS {
                return Err(ProtocolError::InvalidPayload);
            }
            let counts = [payload[1], payload[2], payload[3], payload[4]];
            let total = validate_counts(counts)?;
            let pixel_bytes = total * 3;
            let rest = payload.len() - 5;
            if rest != pixel_bytes && rest != pixel_bytes + 1 {
                return Err(ProtocolError::InvalidPayload);
            }
            let mut frame = FrameZones {
                strip_id,
                counts,
                len: total,
                ..FrameZones::default()
            };
            let mut pos = 5;
            for color in &mut frame.pixels[..total] {
                color.r = payload[pos];
                color.g = payload[pos + 1];
                color.b = payload[pos + 2];
                pos += 3;
            }
            if rest == pixel_bytes + 1 {
                let brightness = payload[pos];
                if brightness > 100 {
                    return Err(ProtocolError::InvalidBrightness(brightness));
                }
                frame.brightness = Some(brightness);
            }
            Ok(Message::Frame(frame))
        }
        kind::SET_BRIGHTNESS => {
            if payload.len() != 2 {
                return Err(ProtocolError::InvalidPayload);
            }
            let strip_id = payload[0];
            let brightness = payload[1];
            if strip_id == ALL_STRIPS {
                return Err(ProtocolError::InvalidPayload);
            }
            if brightness > 100 {
                return Err(ProtocolError::InvalidBrightness(brightness));
            }
            Ok(Message::SetBrightness {
                strip_id,
                brightness,
            })
        }
        kind::SET_STRIP_CONFIG => {
            if payload.len() != 14 {
                return Err(ProtocolError::InvalidPayload);
            }
            let config = StripConfig {
                strip_id: payload[0],
                gpio: payload[1],
                counts: [payload[2], payload[3], payload[4], payload[5]],
                chain: [payload[6], payload[7], payload[8], payload[9]],
                reverse_flags: payload[10],
                gamma_x100: u16::from_le_bytes([payload[11], payload[12]]),
                saturation: payload[13],
            };
            validate_strip_config(&config)?;
            Ok(Message::SetStripConfig(config))
        }
        kind::GET_STATUS => {
            if payload.len() != 1 {
                return Err(ProtocolError::InvalidPayload);
            }
            Ok(Message::GetStatus(payload[0]))
        }
        kind::ACK => match payload.len() {
            0 => Ok(Message::Ack(None)),
            len => {
                if len % STRIP_STATUS_WIRE_LEN != 0 {
                    return Err(ProtocolError::InvalidPayload);
                }
                let count = len / STRIP_STATUS_WIRE_LEN;
                if count > MAX_STRIPS {
                    return Err(ProtocolError::InvalidPayload);
                }
                let mut report = StatusReport {
                    len: count as u8,
                    ..Default::default()
                };
                for (i, record) in report.entries[..count].iter_mut().enumerate() {
                    let base = i * STRIP_STATUS_WIRE_LEN;
                    *record = StripStatus {
                        strip_id: payload[base],
                        mode_id: payload[base + 1],
                        brightness: payload[base + 2],
                        counts: [
                            payload[base + 3],
                            payload[base + 4],
                            payload[base + 5],
                            payload[base + 6],
                        ],
                        chain: [
                            payload[base + 7],
                            payload[base + 8],
                            payload[base + 9],
                            payload[base + 10],
                        ],
                        reverse_flags: payload[base + 11],
                    };
                    validate_status(record)?;
                }
                Ok(Message::Ack(Some(report)))
            }
        },
        kind::NACK => {
            if payload.len() != 1 {
                return Err(ProtocolError::InvalidPayload);
            }
            Ok(Message::Nack(NackCode(payload[0])))
        }
        kind::SET_MODE => {
            if payload.len() < 2 {
                return Err(ProtocolError::InvalidPayload);
            }
            let strip_id = payload[0];
            let mode_id = payload[1];
            let mut params = TlvList::default();
            let mut pos = 2;
            while pos < payload.len() {
                let tlv = decode_tlv(payload, &mut pos)?;
                params.push(tlv)?;
            }
            validate_mode_params(mode_id, &params)?;
            Ok(Message::SetMode(SetMode {
                strip_id,
                mode_id,
                params,
            }))
        }
        kind::BUTTON_EVENT => {
            if payload.len() != 3 {
                return Err(ProtocolError::InvalidPayload);
            }
            Ok(Message::ButtonEvent(ButtonEvent {
                button_id: payload[0],
                action_id: payload[1],
                strip_id: payload[2],
            }))
        }
        kind::SET_DISPLAY => {
            if payload.len() < 5 {
                return Err(ProtocolError::InvalidPayload);
            }
            let mut params = TlvList::default();
            let mut pos = 5;
            while pos < payload.len() {
                let tlv = decode_tlv(payload, &mut pos)?;
                params.push(tlv)?;
            }
            Ok(Message::SetDisplay(SetDisplay {
                model_id: payload[0],
                width: u16::from_le_bytes([payload[1], payload[2]]),
                height: u16::from_le_bytes([payload[3], payload[4]]),
                params,
            }))
        }
        kind::HELLO => {
            if payload.len() < 9 {
                return Err(ProtocolError::InvalidPayload);
            }
            let count = payload[7];
            if count as usize > MAX_DISPLAY_MODELS {
                return Err(ProtocolError::InvalidPayload);
            }
            if payload.len() != 9 + count as usize {
                return Err(ProtocolError::InvalidPayload);
            }
            let mut display_models = [0u8; MAX_DISPLAY_MODELS];
            display_models[..count as usize].copy_from_slice(&payload[8..8 + count as usize]);
            Ok(Message::Hello(Hello {
                proto_version: payload[0],
                fw_major: payload[1],
                fw_minor: payload[2],
                fw_patch: payload[3],
                max_strips: payload[4],
                max_leds: u16::from_le_bytes([payload[5], payload[6]]),
                display_model_count: count,
                display_models,
                button_count: payload[8 + count as usize],
            }))
        }
        kind::HELLO_ACK => {
            if payload.len() != 3 {
                return Err(ProtocolError::InvalidPayload);
            }
            Ok(Message::HelloAck(HelloAck {
                proto_version: payload[0],
                display_model: payload[1],
                max_strips: payload[2],
            }))
        }
        kind::SET_BUTTONS => {
            if payload.is_empty() {
                return Err(ProtocolError::InvalidPayload);
            }
            let count = payload[0];
            if count as usize > MAX_BUTTONS {
                return Err(ProtocolError::InvalidPayload);
            }
            let expected = 1 + SetButtons::ENTRY_LEN * count as usize;
            if payload.len() != expected {
                return Err(ProtocolError::InvalidPayload);
            }
            let mut buttons = [ButtonSpec {
                gpio: 0,
                action_id: action::NEXT_MODE,
                strip_id: ALL_STRIPS,
                debounce_ms: 30,
            }; MAX_BUTTONS];
            for (i, spec) in buttons[..count as usize].iter_mut().enumerate() {
                let base = 1 + i * SetButtons::ENTRY_LEN;
                *spec = ButtonSpec {
                    gpio: payload[base],
                    action_id: payload[base + 1],
                    strip_id: payload[base + 2],
                    debounce_ms: u16::from_le_bytes([payload[base + 3], payload[base + 4]]),
                };
            }
            let set = SetButtons { count, buttons };
            validate_set_buttons(&set)?;
            Ok(Message::SetButtons(set))
        }
        other => Err(ProtocolError::InvalidType(other)),
    }
}

/// Encode one message with the given sequence number into `out`.
///
/// Returns the number of bytes written. The buffer must hold the whole frame
/// (at most [`MAX_FRAME_LEN`] bytes).
pub fn encode_message(msg: &Message, seq: u16, out: &mut [u8]) -> Result<usize, ProtocolError> {
    if out.len() < HEADER_LEN + CRC_LEN {
        return Err(ProtocolError::BufferTooSmall);
    }
    let payload_len = payload_len(msg)?;
    if payload_len > MAX_PAYLOAD {
        return Err(ProtocolError::PayloadTooLarge(payload_len));
    }
    let total = HEADER_LEN + payload_len + CRC_LEN;
    if out.len() < total {
        return Err(ProtocolError::BufferTooSmall);
    }

    out[0..2].copy_from_slice(&MAGIC);
    out[2] = VERSION;
    out[3] = msg.kind();
    out[4..6].copy_from_slice(&seq.to_le_bytes());
    out[6..8].copy_from_slice(&(payload_len as u16).to_le_bytes());
    let written = encode_payload(msg, &mut out[HEADER_LEN..HEADER_LEN + payload_len])?;
    debug_assert_eq!(written, payload_len);
    let crc = crc16_ccitt(&out[..HEADER_LEN + payload_len]);
    out[HEADER_LEN + payload_len..total].copy_from_slice(&crc.to_le_bytes());
    Ok(total)
}

/// Decode a complete frame (header + payload + CRC). Trailing bytes are not
/// accepted; use [`StreamDecoder`] for byte streams.
pub fn decode_message(frame: &[u8]) -> Result<(u16, Message), ProtocolError> {
    if frame.len() < HEADER_LEN + CRC_LEN {
        return Err(ProtocolError::Truncated);
    }
    if frame[0..2] != MAGIC {
        return Err(ProtocolError::InvalidMagic);
    }
    let version = frame[2];
    let kind_id = frame[3];
    let seq = u16::from_le_bytes([frame[4], frame[5]]);
    let payload_len = u16::from_le_bytes([frame[6], frame[7]]) as usize;
    if payload_len > MAX_PAYLOAD {
        return Err(ProtocolError::PayloadTooLarge(payload_len));
    }
    let total = HEADER_LEN + payload_len + CRC_LEN;
    if frame.len() < total {
        return Err(ProtocolError::Truncated);
    }
    if frame.len() > total {
        return Err(ProtocolError::LengthMismatch);
    }
    let expected_crc = u16::from_le_bytes([frame[total - 2], frame[total - 1]]);
    let actual_crc = crc16_ccitt(&frame[..HEADER_LEN + payload_len]);
    if actual_crc != expected_crc {
        return Err(ProtocolError::CrcMismatch);
    }
    if version != VERSION {
        return Err(ProtocolError::UnsupportedVersion(version));
    }
    let payload = &frame[HEADER_LEN..HEADER_LEN + payload_len];
    let message = decode_payload(kind_id, payload)?;
    Ok((seq, message))
}

/// Incremental byte-stream frame decoder with resynchronisation on magic.
///
/// Random garbage or corrupted frames are skipped by scanning for the next
/// [`MAGIC`] byte pair; payloads are never allowed to panic on arbitrary input.
pub struct StreamDecoder {
    buf: [u8; MAX_FRAME_LEN],
    len: usize,
}

impl Default for StreamDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamDecoder {
    pub const fn new() -> Self {
        Self {
            buf: [0; MAX_FRAME_LEN],
            len: 0,
        }
    }

    /// Number of buffered bytes.
    pub const fn buffered(&self) -> usize {
        self.len
    }

    /// Discard all buffered bytes.
    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Append bytes from the stream. If the internal buffer would overflow,
    /// oldest bytes are discarded first.
    pub fn push(&mut self, data: &[u8]) {
        let mut chunk = data;
        if chunk.len() >= MAX_FRAME_LEN {
            chunk = &chunk[chunk.len() - MAX_FRAME_LEN..];
            self.len = 0;
        }
        let needed = self.len + chunk.len();
        if needed > MAX_FRAME_LEN {
            let drop = needed - MAX_FRAME_LEN;
            self.drain(drop);
        }
        self.buf[self.len..self.len + chunk.len()].copy_from_slice(chunk);
        self.len += chunk.len();
    }

    fn drain(&mut self, n: usize) {
        let n = n.min(self.len);
        if n == 0 {
            return;
        }
        self.buf.copy_within(n..self.len, 0);
        self.len -= n;
    }

    fn find_magic(&self) -> Option<usize> {
        if self.len < MAGIC.len() {
            return None;
        }
        (0..=self.len - MAGIC.len()).find(|&i| self.buf[i..i + 2] == MAGIC)
    }

    /// Try to extract the next complete frame.
    ///
    /// Returns `Ok(None)` when more bytes are needed. On a malformed frame an
    /// error is returned and the decoder resynchronises on the next magic
    /// sequence (for valid-CRC messages with an unsupported version or unknown
    /// type the offending frame is consumed).
    pub fn next_frame(&mut self) -> Result<Option<(u16, Message)>, ProtocolError> {
        match self.find_magic() {
            Some(pos) => {
                if pos > 0 {
                    self.drain(pos);
                }
            }
            None => {
                // Keep a trailing potential magic[0] byte.
                if self.len > 0 && self.buf[self.len - 1] == MAGIC[0] {
                    let keep = self.len - 1;
                    self.drain(keep);
                } else {
                    self.len = 0;
                }
                return Ok(None);
            }
        }

        if self.len < HEADER_LEN {
            return Ok(None);
        }
        let payload_len = u16::from_le_bytes([self.buf[6], self.buf[7]]) as usize;
        if payload_len > MAX_PAYLOAD {
            self.drain(1);
            return Err(ProtocolError::PayloadTooLarge(payload_len));
        }
        let total = HEADER_LEN + payload_len + CRC_LEN;
        if self.len < total {
            return Ok(None);
        }

        match decode_message(&self.buf[..total]) {
            Ok(decoded) => {
                self.drain(total);
                Ok(Some(decoded))
            }
            Err(ProtocolError::CrcMismatch) => {
                // May be garbage that happened to contain magic; resync.
                self.drain(1);
                Err(ProtocolError::CrcMismatch)
            }
            Err(err) => {
                // CRC was valid (or header-level error), consume the frame.
                self.drain(total);
                Err(err)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(msg: &Message, seq: u16) -> ([u8; MAX_FRAME_LEN], usize) {
        let mut buf = [0u8; MAX_FRAME_LEN];
        let len = encode_message(msg, seq, &mut buf).unwrap();
        (buf, len)
    }

    fn hex(text: &str) -> ([u8; MAX_FRAME_LEN], usize) {
        let mut out = [0u8; MAX_FRAME_LEN];
        let mut n = 0;
        for word in text.split_whitespace() {
            out[n] = u8::from_str_radix(word, 16).unwrap();
            n += 1;
        }
        (out, n)
    }

    /// Encode `msg`, compare the wire bytes with `text`, and decode back.
    fn assert_doc(msg: &Message, seq: u16, text: &str) {
        let (want, want_len) = hex(text);
        let (buf, len) = encode(msg, seq);
        assert_eq!(
            &buf[..len],
            &want[..want_len],
            "wire bytes differ for {text}"
        );
        let (got_seq, got) = decode_message(&want[..want_len]).unwrap();
        assert_eq!(got_seq, seq);
        assert_eq!(got, *msg);
    }

    #[test]
    fn crc16_ccitt_check_vector() {
        assert_eq!(crc16_ccitt(b"123456789"), 0x29B1);
    }

    #[test]
    fn crc16_empty() {
        assert_eq!(crc16_ccitt(&[]), 0xFFFF);
    }

    #[test]
    fn crc16_incremental_matches_oneshot() {
        let data = b"ambylight protocol frame";
        let mut crc = 0xFFFF;
        for chunk in data.chunks(5) {
            crc = crc16_ccitt_update(crc, chunk);
        }
        assert_eq!(crc, crc16_ccitt(data));
    }

    #[test]
    fn roundtrip_all_message_types() {
        let mut frame = FrameZones::with_counts(0, [3, 2, 1, 0]).unwrap();
        for (i, px) in frame.pixels_mut().iter_mut().enumerate() {
            *px = Rgb8::new((i * 10) as u8, (i * 20) as u8, (i * 30) as u8);
        }
        let mut bright_frame = frame;
        bright_frame.brightness = Some(65);
        let mut static_params = TlvList::default();
        static_params
            .push(Tlv::color(Rgb8::new(0xFF, 0x88, 0x00)))
            .unwrap();
        let mut vendor_params = TlvList::default();
        vendor_params
            .push(Tlv::new(0x42, b"vendor!").unwrap())
            .unwrap();
        let status = StatusReport {
            entries: [
                StripStatus {
                    strip_id: 0,
                    mode_id: mode::AMBI_LIGHT,
                    brightness: 80,
                    counts: [32, 18, 32, 18],
                    chain: [3, 0, 1, 2],
                    reverse_flags: 0b0101,
                },
                StripStatus::default(),
            ],
            len: 1,
        };
        let cases = [
            Message::Frame(frame),
            Message::Frame(bright_frame),
            Message::SetBrightness {
                strip_id: 1,
                brightness: 50,
            },
            Message::SetStripConfig(StripConfig {
                strip_id: 0,
                gpio: 4,
                counts: [32, 18, 32, 0],
                chain: [3, 0, 1, 2],
                reverse_flags: 0,
                gamma_x100: 220,
                saturation: 100,
            }),
            Message::GetStatus(ALL_STRIPS),
            Message::Ack(None),
            Message::Ack(Some(status)),
            Message::Nack(NackCode::MODE_NOT_SUPPORTED),
            Message::SetMode(SetMode {
                strip_id: 0,
                mode_id: mode::STATIC,
                params: static_params,
            }),
            Message::SetMode(SetMode {
                strip_id: ALL_STRIPS,
                mode_id: 0x90,
                params: vendor_params,
            }),
            Message::ButtonEvent(ButtonEvent {
                button_id: 0,
                action_id: action::NEXT_MODE,
                strip_id: ALL_STRIPS,
            }),
            Message::SetDisplay(SetDisplay {
                model_id: display::ST7789,
                width: 170,
                height: 320,
                params: TlvList::default(),
            }),
            Message::Hello(Hello {
                proto_version: VERSION,
                fw_major: 0,
                fw_minor: 2,
                fw_patch: 0,
                max_strips: 2,
                max_leds: 256,
                display_model_count: 1,
                display_models: [display::ST7789, 0, 0, 0],
                button_count: 0,
            }),
            Message::HelloAck(HelloAck {
                proto_version: VERSION,
                display_model: 0xFF,
                max_strips: 1,
            }),
            Message::SetButtons(SetButtons {
                // Trailing slots beyond `count` stay at the decode default so
                // round-trip equality holds.
                count: 2,
                buttons: [
                    ButtonSpec {
                        gpio: 14,
                        action_id: action::NEXT_MODE,
                        strip_id: ALL_STRIPS,
                        debounce_ms: 30,
                    },
                    ButtonSpec {
                        gpio: 8,
                        action_id: action::BRIGHTNESS_UP,
                        strip_id: 0,
                        debounce_ms: 20,
                    },
                    ButtonSpec {
                        gpio: 0,
                        action_id: action::NEXT_MODE,
                        strip_id: ALL_STRIPS,
                        debounce_ms: 30,
                    },
                    ButtonSpec {
                        gpio: 0,
                        action_id: action::NEXT_MODE,
                        strip_id: ALL_STRIPS,
                        debounce_ms: 30,
                    },
                    ButtonSpec {
                        gpio: 0,
                        action_id: action::NEXT_MODE,
                        strip_id: ALL_STRIPS,
                        debounce_ms: 30,
                    },
                    ButtonSpec {
                        gpio: 0,
                        action_id: action::NEXT_MODE,
                        strip_id: ALL_STRIPS,
                        debounce_ms: 30,
                    },
                    ButtonSpec {
                        gpio: 0,
                        action_id: action::NEXT_MODE,
                        strip_id: ALL_STRIPS,
                        debounce_ms: 30,
                    },
                    ButtonSpec {
                        gpio: 0,
                        action_id: action::NEXT_MODE,
                        strip_id: ALL_STRIPS,
                        debounce_ms: 30,
                    },
                ],
            }),
        ];
        for (index, msg) in cases.iter().enumerate() {
            let seq = 0x1234 + index as u16;
            let (buf, len) = encode(msg, seq);
            let (got_seq, got_msg) = decode_message(&buf[..len]).unwrap();
            assert_eq!(got_seq, seq);
            assert_eq!(&got_msg, msg);
        }
    }

    #[test]
    fn doc_examples_match_wire_format() {
        // Hello: fw 0.2.0, 2 strips, max 256 LEDs, displays [st7789], 0 buttons.
        assert_doc(
            &Message::Hello(Hello {
                proto_version: VERSION,
                fw_major: 0,
                fw_minor: 2,
                fw_patch: 0,
                max_strips: 2,
                max_leds: 256,
                display_model_count: 1,
                display_models: [display::ST7789, 0, 0, 0],
                button_count: 0,
            }),
            0,
            "41 4C 02 0A 00 00 0A 00 02 00 02 00 02 00 01 01 01 00 F7 6D",
        );

        // HelloAck: version 2, no display, 1 strip.
        assert_doc(
            &Message::HelloAck(HelloAck {
                proto_version: VERSION,
                display_model: 0xFF,
                max_strips: 1,
            }),
            0,
            "41 4C 02 0B 00 00 03 00 02 FF 01 53 5E",
        );

        // SetStripConfig: strip 0, gpio 4, top=32 right=18 bottom=32 left=0,
        // chain left,top,right,bottom, gamma 2.20, saturation 100.
        assert_doc(
            &Message::SetStripConfig(StripConfig {
                strip_id: 0,
                gpio: 4,
                counts: [32, 18, 32, 0],
                chain: [3, 0, 1, 2],
                reverse_flags: 0,
                gamma_x100: 220,
                saturation: 100,
            }),
            1,
            "41 4C 02 03 01 00 0E 00 00 04 20 12 20 00 03 00 01 02 00 DC 00 64 EB FE",
        );

        // SetMode: strip 0 -> static, color #ff8800.
        let mut params = TlvList::default();
        params
            .push(Tlv::color(Rgb8::new(0xFF, 0x88, 0x00)))
            .unwrap();
        assert_doc(
            &Message::SetMode(SetMode {
                strip_id: 0,
                mode_id: mode::STATIC,
                params,
            }),
            2,
            "41 4C 02 07 02 00 07 00 00 02 01 03 FF 88 00 4D 83",
        );

        // Frame: strip 0, one red zone on top.
        let mut frame = FrameZones::with_counts(0, [1, 0, 0, 0]).unwrap();
        frame.pixels[0] = Rgb8::new(0xFF, 0, 0);
        assert_doc(
            &Message::Frame(frame),
            3,
            "41 4C 02 01 03 00 08 00 00 01 00 00 00 FF 00 00 8F 53",
        );

        // SetBrightness: strip 1, brightness 50.
        assert_doc(
            &Message::SetBrightness {
                strip_id: 1,
                brightness: 50,
            },
            4,
            "41 4C 02 02 04 00 02 00 01 32 03 37",
        );

        // GetStatus: all strips.
        assert_doc(
            &Message::GetStatus(ALL_STRIPS),
            5,
            "41 4C 02 04 05 00 01 00 FF 3A 27",
        );

        // ButtonEvent: button 0, next_mode, all strips.
        assert_doc(
            &Message::ButtonEvent(ButtonEvent {
                button_id: 0,
                action_id: action::NEXT_MODE,
                strip_id: ALL_STRIPS,
            }),
            0,
            "41 4C 02 08 00 00 03 00 00 01 FF 59 C6",
        );

        // SetButtons: two buttons (gpio 14 next_mode all, gpio 8 brightness_up
        // strip 0). Trailing slots stay at the decode default.
        assert_doc(
            &Message::SetButtons(SetButtons {
                count: 2,
                buttons: [
                    ButtonSpec {
                        gpio: 14,
                        action_id: action::NEXT_MODE,
                        strip_id: ALL_STRIPS,
                        debounce_ms: 30,
                    },
                    ButtonSpec {
                        gpio: 8,
                        action_id: action::BRIGHTNESS_UP,
                        strip_id: 0,
                        debounce_ms: 20,
                    },
                    ButtonSpec {
                        gpio: 0,
                        action_id: action::NEXT_MODE,
                        strip_id: ALL_STRIPS,
                        debounce_ms: 30,
                    },
                    ButtonSpec {
                        gpio: 0,
                        action_id: action::NEXT_MODE,
                        strip_id: ALL_STRIPS,
                        debounce_ms: 30,
                    },
                    ButtonSpec {
                        gpio: 0,
                        action_id: action::NEXT_MODE,
                        strip_id: ALL_STRIPS,
                        debounce_ms: 30,
                    },
                    ButtonSpec {
                        gpio: 0,
                        action_id: action::NEXT_MODE,
                        strip_id: ALL_STRIPS,
                        debounce_ms: 30,
                    },
                    ButtonSpec {
                        gpio: 0,
                        action_id: action::NEXT_MODE,
                        strip_id: ALL_STRIPS,
                        debounce_ms: 30,
                    },
                    ButtonSpec {
                        gpio: 0,
                        action_id: action::NEXT_MODE,
                        strip_id: ALL_STRIPS,
                        debounce_ms: 30,
                    },
                ],
            }),
            0,
            "41 4C 02 0C 00 00 0B 00 02 0E 01 FF 1E 00 08 04 00 14 00 82 C6",
        );
    }

    #[test]
    fn header_layout_is_little_endian() {
        let (buf, len) = encode(
            &Message::SetBrightness {
                strip_id: 1,
                brightness: 42,
            },
            0xBEEF,
        );
        assert_eq!(&buf[0..2], b"AL");
        assert_eq!(buf[2], VERSION);
        assert_eq!(buf[3], kind::SET_BRIGHTNESS);
        assert_eq!(&buf[4..6], &[0xEF, 0xBE]);
        assert_eq!(&buf[6..8], &[2, 0]);
        assert_eq!(&buf[8..10], &[1, 42]);
        assert_eq!(len, 8 + 2 + 2);
    }

    #[test]
    fn frame_payload_layout_without_brightness() {
        let mut frame = FrameZones::with_counts(0, [1, 0, 0, 0]).unwrap();
        frame.pixels[0] = Rgb8::new(1, 2, 3);
        let (buf, len) = encode(&Message::Frame(frame), 1);
        assert_eq!(&buf[8..16], &[0, 1, 0, 0, 0, 1, 2, 3]);
        assert_eq!(u16::from_le_bytes([buf[6], buf[7]]), 8);
        assert_eq!(len, HEADER_LEN + 8 + CRC_LEN);
    }

    #[test]
    fn frame_payload_layout_with_brightness() {
        let mut frame = FrameZones::with_counts(0, [1, 0, 0, 0]).unwrap();
        frame.pixels[0] = Rgb8::new(1, 2, 3);
        frame.brightness = Some(77);
        let (buf, len) = encode(&Message::Frame(frame), 1);
        assert_eq!(&buf[8..17], &[0, 1, 0, 0, 0, 1, 2, 3, 77]);
        assert_eq!(u16::from_le_bytes([buf[6], buf[7]]), 9);
        assert_eq!(len, HEADER_LEN + 9 + CRC_LEN);
    }

    #[test]
    fn strip_config_layout() {
        let config = StripConfig {
            strip_id: 0,
            gpio: 4,
            counts: [32, 18, 32, 0],
            chain: [3, 0, 1, 2],
            reverse_flags: 0b0101,
            gamma_x100: 220,
            saturation: 100,
        };
        let (buf, _) = encode(&Message::SetStripConfig(config), 0);
        assert_eq!(
            &buf[8..22],
            &[0, 4, 32, 18, 32, 0, 3, 0, 1, 2, 0b0101, 0xDC, 0x00, 100]
        );
        assert!(config.reverse(SIDE_TOP));
        assert!(!config.reverse(SIDE_RIGHT));
    }

    #[test]
    fn max_zone_frame_roundtrip() {
        let counts = [64, 64, 64, 0];
        let mut frame = FrameZones::with_counts(0, counts).unwrap();
        for (i, px) in frame.pixels_mut().iter_mut().enumerate() {
            *px = Rgb8::new(i as u8, 255 - i as u8, (i * 7) as u8);
        }
        frame.brightness = Some(100);
        let (buf, len) = encode(&Message::Frame(frame), 65535);
        assert!(len <= MAX_FRAME_LEN);
        let (seq, decoded) = decode_message(&buf[..len]).unwrap();
        assert_eq!(seq, 65535);
        assert_eq!(decoded, Message::Frame(frame));
    }

    #[test]
    fn encode_detects_small_buffers() {
        let mut small = [0u8; 9];
        assert_eq!(
            encode_message(
                &Message::SetBrightness {
                    strip_id: 0,
                    brightness: 10
                },
                0,
                &mut small
            ),
            Err(ProtocolError::BufferTooSmall)
        );
        let mut exact = [0u8; 11];
        assert_eq!(
            encode_message(&Message::GetStatus(0), 0, &mut exact),
            Ok(11)
        );
        let mut frame_buf = [0u8; 12];
        let frame = FrameZones::with_counts(0, [1, 0, 0, 0]).unwrap();
        assert_eq!(
            encode_message(&Message::Frame(frame), 0, &mut frame_buf),
            Err(ProtocolError::BufferTooSmall)
        );
    }

    #[test]
    fn encode_validation_errors() {
        let mut buf = [0u8; 64];
        assert_eq!(
            encode_message(
                &Message::SetBrightness {
                    strip_id: 0,
                    brightness: 101
                },
                0,
                &mut buf
            ),
            Err(ProtocolError::InvalidBrightness(101))
        );
        assert_eq!(
            encode_message(
                &Message::SetBrightness {
                    strip_id: ALL_STRIPS,
                    brightness: 50
                },
                0,
                &mut buf
            ),
            Err(ProtocolError::InvalidPayload)
        );

        let mut frame = FrameZones::with_counts(0, [1, 0, 0, 0]).unwrap();
        frame.strip_id = ALL_STRIPS;
        assert_eq!(
            encode_message(&Message::Frame(frame), 0, &mut buf),
            Err(ProtocolError::InvalidPayload)
        );
        frame = FrameZones::with_counts(0, [1, 0, 0, 0]).unwrap();
        frame.len = 0;
        assert_eq!(
            encode_message(&Message::Frame(frame), 0, &mut buf),
            Err(ProtocolError::InvalidPayload)
        );
        frame = FrameZones::with_counts(0, [1, 0, 0, 0]).unwrap();
        frame.brightness = Some(101);
        assert_eq!(
            encode_message(&Message::Frame(frame), 0, &mut buf),
            Err(ProtocolError::InvalidBrightness(101))
        );
        let bogus = FrameZones {
            counts: [65, 0, 0, 0],
            ..FrameZones::default()
        };
        assert_eq!(
            encode_message(&Message::Frame(bogus), 0, &mut buf),
            Err(ProtocolError::TooManyZones)
        );

        // Bad chain / gamma / saturation / reverse flags.
        let bad_chain = StripConfig {
            chain: [0, 0, 1, 2],
            ..StripConfig::default()
        };
        assert_eq!(
            encode_message(&Message::SetStripConfig(bad_chain), 0, &mut buf),
            Err(ProtocolError::InvalidChain)
        );
        let bad_gamma = StripConfig {
            gamma_x100: 10,
            ..StripConfig::default()
        };
        assert_eq!(
            encode_message(&Message::SetStripConfig(bad_gamma), 0, &mut buf),
            Err(ProtocolError::InvalidPayload)
        );
        let bad_sat = StripConfig {
            saturation: 201,
            ..StripConfig::default()
        };
        assert_eq!(
            encode_message(&Message::SetStripConfig(bad_sat), 0, &mut buf),
            Err(ProtocolError::InvalidPayload)
        );
        let bad_flags = StripConfig {
            reverse_flags: 0x10,
            ..StripConfig::default()
        };
        assert_eq!(
            encode_message(&Message::SetStripConfig(bad_flags), 0, &mut buf),
            Err(ProtocolError::InvalidPayload)
        );
        let all_strips_cfg = StripConfig {
            strip_id: ALL_STRIPS,
            ..StripConfig::default()
        };
        assert_eq!(
            encode_message(&Message::SetStripConfig(all_strips_cfg), 0, &mut buf),
            Err(ProtocolError::InvalidPayload)
        );

        // Mode registry rules.
        let empty = TlvList::default();
        let mut with_color = TlvList::default();
        with_color.push(Tlv::color(Rgb8::new(1, 2, 3))).unwrap();
        assert_eq!(
            encode_message(
                &Message::SetMode(SetMode {
                    strip_id: 0,
                    mode_id: mode::STATIC,
                    params: empty,
                }),
                0,
                &mut buf
            ),
            Err(ProtocolError::InvalidPayload)
        );
        assert_eq!(
            encode_message(
                &Message::SetMode(SetMode {
                    strip_id: 0,
                    mode_id: mode::AMBI_LIGHT,
                    params: with_color,
                }),
                0,
                &mut buf
            ),
            Err(ProtocolError::InvalidPayload)
        );
        // TlvList itself enforces the limit: MAX_TLVS entries fit, the next push
        // fails, so an oversized list can never reach the encoder.
        let mut too_many_tags = TlvList::default();
        for i in 0..MAX_TLVS {
            too_many_tags
                .push(Tlv::new(0x40 + i as u8, b"x").unwrap())
                .unwrap();
        }
        assert!(too_many_tags.push(Tlv::new(0x4F, b"y").unwrap()).is_err());

        // Status report limits.
        let mut report = StatusReport::default();
        report.entries[0] = StripStatus {
            strip_id: 0,
            mode_id: 1,
            brightness: 101,
            counts: [0; 4],
            chain: [0, 1, 2, 3],
            reverse_flags: 0,
        };
        report.len = 1;
        assert_eq!(
            encode_message(&Message::Ack(Some(report)), 0, &mut buf),
            Err(ProtocolError::InvalidBrightness(101))
        );
    }

    #[test]
    fn decode_errors_head() {
        assert_eq!(decode_message(&[]), Err(ProtocolError::Truncated));
        assert_eq!(
            decode_message(b"XX1234567890"),
            Err(ProtocolError::InvalidMagic)
        );

        let (buf, len) = encode(&Message::GetStatus(0), 1);
        let mut corrupted = buf;
        corrupted[len - 1] ^= 0xFF;
        assert_eq!(
            decode_message(&corrupted[..len]),
            Err(ProtocolError::CrcMismatch)
        );
        assert_eq!(
            decode_message(&buf[..len - 1]),
            Err(ProtocolError::Truncated)
        );
        let mut extra = [0u8; MAX_FRAME_LEN];
        extra[..len].copy_from_slice(&buf[..len]);
        assert_eq!(
            decode_message(&extra[..len + 1]),
            Err(ProtocolError::LengthMismatch)
        );
    }

    #[test]
    fn decode_version_mismatch_after_crc() {
        let (mut buf, len) = encode(&Message::GetStatus(0), 7);
        buf[2] = 1;
        let crc = crc16_ccitt(&buf[..len - 2]);
        buf[len - 2..len].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(
            decode_message(&buf[..len]),
            Err(ProtocolError::UnsupportedVersion(1))
        );
    }

    #[test]
    fn decode_payload_length_errors() {
        let mut buf = [0u8; MAX_FRAME_LEN];
        let build = |kind_id: u8, payload: &[u8], out: &mut [u8]| -> usize {
            out[0..2].copy_from_slice(&MAGIC);
            out[2] = VERSION;
            out[3] = kind_id;
            out[4..6].copy_from_slice(&0u16.to_le_bytes());
            out[6..8].copy_from_slice(&(payload.len() as u16).to_le_bytes());
            out[8..8 + payload.len()].copy_from_slice(payload);
            let total = 8 + payload.len() + 2;
            let crc = crc16_ccitt(&out[..total - 2]);
            out[total - 2..total].copy_from_slice(&crc.to_le_bytes());
            total
        };
        // Build a frame, then decode it; avoids borrowing `buf` twice.
        let check = |buf: &[u8], n: usize| decode_message(&buf[..n]);

        // Frame: too short, bad strip id, bad brightness, too many zones.
        let n = build(kind::FRAME, &[0], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));
        let n = build(kind::FRAME, &[0xFF, 1, 0, 0, 0, 1, 2, 3], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));
        let n = build(kind::FRAME, &[0, 1, 0, 0, 0, 1, 2, 3, 101], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidBrightness(101)));
        let n = build(kind::FRAME, &[0, 65, 0, 0, 0], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::TooManyZones));
        let n = build(kind::FRAME, &[0, 1, 0, 0, 0, 1, 2], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));

        // SetBrightness.
        let n = build(kind::SET_BRIGHTNESS, &[], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));
        let n = build(kind::SET_BRIGHTNESS, &[0, 101], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidBrightness(101)));
        let n = build(kind::SET_BRIGHTNESS, &[0xFF, 50], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));

        // SetStripConfig: bad length, bad chain, bad gamma.
        let n = build(kind::SET_STRIP_CONFIG, &[0; 13], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));
        let n = build(
            kind::SET_STRIP_CONFIG,
            &[0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 0xDC, 0x00, 100],
            &mut buf,
        );
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidChain));
        let n = build(
            kind::SET_STRIP_CONFIG,
            &[0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 0, 10, 0, 100],
            &mut buf,
        );
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));

        // GetStatus.
        let n = build(kind::GET_STATUS, &[0], &mut buf);
        assert_eq!(check(&buf, n), Ok((0, Message::GetStatus(0))));

        // Ack: bad length, too many records, bad brightness.
        let n = build(kind::ACK, &[0; 3], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));
        let n = build(kind::ACK, &[0; STRIP_STATUS_WIRE_LEN * 3], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));
        let n = build(
            kind::ACK,
            &[50, 50, 101, 0, 0, 0, 0, 0, 1, 2, 3, 0, 0, 0],
            &mut buf,
        );
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidBrightness(101)));

        // SetMode: missing color for static, params for ambilight, bad TLV len.
        let n = build(kind::SET_MODE, &[0, mode::STATIC], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));
        let n = build(kind::SET_MODE, &[0, mode::STATIC, 1, 2, 0xFF], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));
        let n = build(kind::SET_MODE, &[0, mode::AMBI_LIGHT, 9, 0], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));

        // ButtonEvent / SetDisplay / Hello / HelloAck lengths.
        let n = build(kind::BUTTON_EVENT, &[0, 1], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));
        let n = build(kind::SET_DISPLAY, &[1, 0xA6, 0], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));
        let n = build(kind::HELLO, &[2; 8], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));
        let n = build(kind::HELLO_ACK, &[2, 0xFF], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));

        // SetButtons: empty payload, count above MAX_BUTTONS, length
        // mismatch, unregistered action id.
        let n = build(kind::SET_BUTTONS, &[], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));
        let n = build(kind::SET_BUTTONS, &[9], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));
        let n = build(kind::SET_BUTTONS, &[1, 14, 0x01, 0xFF], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));
        let n = build(
            kind::SET_BUTTONS,
            &[1, 14, 0x50, 0xFF, 0x1E, 0x00],
            &mut buf,
        );
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidPayload));
        let n = build(kind::SET_BUTTONS, &[0], &mut buf);
        assert_eq!(
            check(&buf, n),
            Ok((
                0,
                Message::SetButtons(SetButtons {
                    count: 0,
                    buttons: [ButtonSpec {
                        gpio: 0,
                        action_id: action::NEXT_MODE,
                        strip_id: ALL_STRIPS,
                        debounce_ms: 30,
                    }; MAX_BUTTONS]
                })
            ))
        );

        // Unknown type.
        let n = build(99, &[], &mut buf);
        assert_eq!(check(&buf, n), Err(ProtocolError::InvalidType(99)));

        // Payload length header larger than MAX_PAYLOAD.
        buf[0..2].copy_from_slice(&MAGIC);
        buf[2] = VERSION;
        buf[3] = kind::GET_STATUS;
        buf[4..6].copy_from_slice(&0u16.to_le_bytes());
        buf[6..8].copy_from_slice(&((MAX_PAYLOAD + 1) as u16).to_le_bytes());
        assert_eq!(
            decode_message(&buf[..HEADER_LEN + CRC_LEN]),
            Err(ProtocolError::PayloadTooLarge(MAX_PAYLOAD + 1))
        );
    }

    #[test]
    fn unknown_tlv_tags_are_ignored() {
        let mut params = TlvList::default();
        params.push(Tlv::color(Rgb8::new(1, 2, 3))).unwrap();
        params.push(Tlv::new(0x7E, b"??").unwrap()).unwrap();
        let msg = Message::SetMode(SetMode {
            strip_id: 0,
            mode_id: mode::STATIC,
            params,
        });
        let (buf, len) = encode(&msg, 0);
        let (_, decoded) = decode_message(&buf[..len]).unwrap();
        assert_eq!(decoded, msg);
    }

    #[test]
    fn tlv_helpers() {
        let tlv = Tlv::new(0x42, b"abc").unwrap();
        assert_eq!(tlv.len, 3);
        assert_eq!(tlv.value_slice(), b"abc");
        assert!(Tlv::new(1, b"123456789").is_err());
        let color = Tlv::color(Rgb8::new(1, 2, 3));
        assert_eq!(color.tag, mode_tag::COLOR);
        assert_eq!(color.as_color(), Some(Rgb8::new(1, 2, 3)));
        let mut list = TlvList::default();
        list.push(color).unwrap();
        assert_eq!(list.find(mode_tag::COLOR), Some(&color));
        assert_eq!(list.wire_len(), 5);
        let mut full = TlvList::default();
        for i in 0..MAX_TLVS {
            full.push(Tlv::new(i as u8, b"x").unwrap()).unwrap();
        }
        assert!(full.push(Tlv::new(9, b"y").unwrap()).is_err());
    }

    #[test]
    fn stream_decoder_handles_fragmentation_and_garbage() {
        let mut stream = StreamDecoder::new();
        stream.push(b"garbage");
        assert_eq!(stream.next_frame(), Ok(None));
        stream.push(b"AL");
        assert_eq!(stream.next_frame(), Ok(None));
        let (buf1, len1) = encode(
            &Message::SetBrightness {
                strip_id: 0,
                brightness: 10,
            },
            1,
        );
        let (buf2, len2) = encode(&Message::GetStatus(0), 2);
        let mut wire = [0u8; 64];
        wire[..len1].copy_from_slice(&buf1[..len1]);
        wire[len1..len1 + len2].copy_from_slice(&buf2[..len2]);
        for &byte in &wire[..len1 + len2] {
            stream.push(&[byte]);
            if let Ok(Some((seq, msg))) = stream.next_frame() {
                if seq == 1 {
                    assert_eq!(
                        msg,
                        Message::SetBrightness {
                            strip_id: 0,
                            brightness: 10
                        }
                    );
                } else {
                    assert_eq!(seq, 2);
                    assert_eq!(msg, Message::GetStatus(0));
                }
            }
        }
        assert_eq!(stream.next_frame(), Ok(None));
        assert_eq!(stream.buffered(), 0);
    }

    #[test]
    fn stream_decoder_resyncs_after_crc_error() {
        let mut stream = StreamDecoder::new();
        let (mut bad, bad_len) = encode(&Message::GetStatus(0), 1);
        bad[bad_len - 1] ^= 0x55;
        let (good, good_len) = encode(&Message::GetStatus(1), 2);
        stream.push(&bad[..bad_len]);
        assert_eq!(stream.next_frame(), Err(ProtocolError::CrcMismatch));
        stream.push(&good[..good_len]);
        let mut found = None;
        for _ in 0..4 {
            match stream.next_frame() {
                Ok(Some(frame)) => {
                    found = Some(frame);
                    break;
                }
                Ok(None) => break,
                Err(_) => continue,
            }
        }
        assert_eq!(found, Some((2, Message::GetStatus(1))));
    }

    #[test]
    fn stream_decoder_survives_bad_length_and_bad_payload() {
        let mut stream = StreamDecoder::new();
        let mut bad_len = [0u8; HEADER_LEN + CRC_LEN];
        bad_len[0..2].copy_from_slice(&MAGIC);
        bad_len[2] = VERSION;
        bad_len[3] = kind::GET_STATUS;
        bad_len[6..8].copy_from_slice(&((MAX_PAYLOAD + 1) as u16).to_le_bytes());
        stream.push(&bad_len);
        assert_eq!(
            stream.next_frame(),
            Err(ProtocolError::PayloadTooLarge(MAX_PAYLOAD + 1))
        );

        let mut stream = StreamDecoder::new();
        // Valid CRC but unknown type consumes the frame.
        let mut frame = [0u8; 16];
        frame[0..2].copy_from_slice(&MAGIC);
        frame[2] = VERSION;
        frame[3] = 77;
        let crc = crc16_ccitt(&frame[..HEADER_LEN]);
        frame[HEADER_LEN..HEADER_LEN + 2].copy_from_slice(&crc.to_le_bytes());
        stream.push(&frame[..HEADER_LEN + 2]);
        assert_eq!(stream.next_frame(), Err(ProtocolError::InvalidType(77)));
        assert_eq!(stream.buffered(), 0);
    }

    #[test]
    fn stream_decoder_edge_cases() {
        let mut stream = StreamDecoder::new();
        stream.push(&[MAGIC[0], MAGIC[0], MAGIC[0]]);
        assert_eq!(stream.next_frame(), Ok(None));
        assert_eq!(stream.buffered(), 1);
        stream.push(b"zz");
        assert_eq!(stream.next_frame(), Ok(None));
        assert_eq!(stream.buffered(), 0);

        // Large push keeps only the tail and still decodes a frame ending there.
        let (buf, len) = encode(&Message::GetStatus(9), 9);
        let mut big = [0u8; MAX_FRAME_LEN + 100];
        let split = big.len() - len;
        big[..split].fill(b'x');
        big[split..].copy_from_slice(&buf[..len]);
        stream.clear();
        stream.push(&big);
        assert_eq!(
            stream.next_frame().unwrap(),
            Some((9, Message::GetStatus(9)))
        );
        assert_eq!(stream.next_frame().unwrap(), None);

        // Fill buffer close to capacity with garbage, then push again.
        let mut junk = [0u8; MAX_FRAME_LEN];
        junk.fill(b'q');
        stream.clear();
        stream.push(&junk);
        stream.push(b"tail");
        assert_eq!(stream.next_frame(), Ok(None));
    }

    #[test]
    fn random_bytes_never_panic() {
        let mut state = 0x1234_5678_9ABC_DEF0u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut stream = StreamDecoder::new();
        for _ in 0..2000 {
            let byte = (next() & 0xFF) as u8;
            stream.push(&[byte]);
            for _ in 0..2 {
                match stream.next_frame() {
                    Ok(Some(_)) | Ok(None) => break,
                    Err(_) => continue,
                }
            }
        }
        // Also feed slices larger than the buffer.
        let mut big = [0u8; 2048];
        for chunk in big.chunks_mut(64) {
            for b in chunk.iter_mut() {
                *b = (next() & 0xFF) as u8;
            }
            stream.push(chunk);
            let _ = stream.next_frame();
        }
    }

    #[test]
    fn error_display_is_non_empty() {
        use core::fmt::Write;
        struct Buf {
            bytes: [u8; 128],
            len: usize,
        }
        impl Write for Buf {
            fn write_str(&mut self, s: &str) -> fmt::Result {
                let end = (self.len + s.len()).min(self.bytes.len());
                self.bytes[self.len..end].copy_from_slice(&s.as_bytes()[..end - self.len]);
                self.len = end;
                Ok(())
            }
        }
        let errors = [
            ProtocolError::BufferTooSmall,
            ProtocolError::InvalidMagic,
            ProtocolError::UnsupportedVersion(9),
            ProtocolError::CrcMismatch,
            ProtocolError::PayloadTooLarge(9999),
            ProtocolError::Truncated,
            ProtocolError::LengthMismatch,
            ProtocolError::InvalidType(1),
            ProtocolError::InvalidPayload,
            ProtocolError::TooManyZones,
            ProtocolError::InvalidBrightness(200),
            ProtocolError::InvalidChain,
        ];
        for err in errors {
            let mut buf = Buf {
                bytes: [0; 128],
                len: 0,
            };
            write!(buf, "{err}").unwrap();
            assert!(buf.len > 0);
        }
    }
}

#[cfg(test)]
mod v1;
