//! Legacy protocol v1 codec.
//!
//! Kept verbatim as a test-only module: the wire protocol is v2 now, but the
//! v1 types and codec stay here so their regression tests keep passing.
#![allow(dead_code)]

//! Wire protocol shared between the Ambylight host daemon and ESP32 firmware.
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
//! included). Payloads are documented in `docs/protocol.md`.

use core::fmt;

/// Two-byte frame magic used for stream resynchronisation ("AL").
pub const MAGIC: [u8; 2] = *b"AL";

/// Protocol version implemented by this crate.
pub const VERSION: u8 = 1;

/// Size of the fixed frame header in bytes.
pub const HEADER_LEN: usize = 8;

/// Size of the trailing CRC16 in bytes.
pub const CRC_LEN: usize = 2;

/// Maximum payload size in bytes.
pub const MAX_PAYLOAD: usize = 1024;

/// Maximum wire size of one frame.
pub const MAX_FRAME_LEN: usize = HEADER_LEN + MAX_PAYLOAD + CRC_LEN;

/// Maximum number of zones per side.
pub const MAX_ZONES_PER_SIDE: usize = 64;

/// Maximum number of zones per frame across all four sides.
pub const MAX_TOTAL_ZONES: usize = 192;

/// Side indices used in [`FrameZones::counts`] and [`Geometry`].
pub const SIDE_TOP: usize = 0;
pub const SIDE_RIGHT: usize = 1;
pub const SIDE_BOTTOM: usize = 2;
pub const SIDE_LEFT: usize = 3;

/// Wire message type identifiers.
pub mod kind {
    pub const FRAME: u8 = 1;
    pub const SET_BRIGHTNESS: u8 = 2;
    pub const SET_GEOMETRY: u8 = 3;
    pub const GET_STATUS: u8 = 4;
    pub const ACK: u8 = 5;
    pub const NACK: u8 = 6;
    /// Extension: gamma and saturation settings.
    pub const SET_RENDER: u8 = 7;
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
    InvalidRenderSettings,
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
            Self::InvalidBrightness(v) => write!(f, "brightness {v} is outside 0..=100"),
            Self::InvalidRenderSettings => f.write_str("invalid render settings"),
        }
    }
}

impl core::error::Error for ProtocolError {}

/// NACK reason code carried in a `Nack` payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NackCode(pub u8);

impl NackCode {
    pub const UNSUPPORTED_VERSION: Self = Self(1);
    pub const BAD_CRC: Self = Self(2);
    pub const BAD_LENGTH: Self = Self(3);
    pub const UNKNOWN_TYPE: Self = Self(4);
    pub const INVALID_PAYLOAD: Self = Self(5);
    pub const UNSUPPORTED: Self = Self(6);
}

/// LED strip geometry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Geometry {
    pub top: u8,
    pub right: u8,
    pub bottom: u8,
    pub left: u8,
    pub reverse_top: bool,
    pub reverse_right: bool,
    pub reverse_bottom: bool,
    pub reverse_left: bool,
    pub serpentine: bool,
}

impl Geometry {
    /// Pack the boolean flags into the wire flags byte.
    pub const fn flags(&self) -> u8 {
        (self.reverse_top as u8)
            | ((self.reverse_right as u8) << 1)
            | ((self.reverse_bottom as u8) << 2)
            | ((self.reverse_left as u8) << 3)
            | ((self.serpentine as u8) << 4)
    }

    /// Decode counts and the wire flags byte.
    pub const fn from_counts_and_flags(counts: [u8; 4], flags: u8) -> Self {
        Self {
            top: counts[0],
            right: counts[1],
            bottom: counts[2],
            left: counts[3],
            reverse_top: flags & 0x01 != 0,
            reverse_right: flags & 0x02 != 0,
            reverse_bottom: flags & 0x04 != 0,
            reverse_left: flags & 0x08 != 0,
            serpentine: flags & 0x10 != 0,
        }
    }

    /// Total number of LEDs across all four sides.
    pub const fn total_leds(&self) -> usize {
        self.top as usize + self.right as usize + self.bottom as usize + self.left as usize
    }

    pub const fn counts(&self) -> [u8; 4] {
        [self.top, self.right, self.bottom, self.left]
    }
}

/// Gamma and saturation settings applied by the firmware.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderSettings {
    /// Gamma multiplied by 100 (for example 220 = gamma 2.20).
    pub gamma_x100: u16,
    /// Saturation percentage, 0..=200.
    pub saturation: u8,
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            gamma_x100: 220,
            saturation: 100,
        }
    }
}

impl RenderSettings {
    pub const MIN_GAMMA_X100: u16 = 50;
    pub const MAX_GAMMA_X100: u16 = 500;
    pub const MAX_SATURATION: u8 = 200;

    pub const fn is_valid(&self) -> bool {
        self.gamma_x100 >= Self::MIN_GAMMA_X100
            && self.gamma_x100 <= Self::MAX_GAMMA_X100
            && self.saturation <= Self::MAX_SATURATION
    }
}

/// Per-side colour zones for one captured frame.
///
/// `counts` is ordered `[top, right, bottom, left]`; pixels follow the same
/// order, side by side. `brightness` is an optional instant override in
/// 0..=100.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameZones {
    pub counts: [u8; 4],
    pub brightness: Option<u8>,
    pub pixels: [Rgb8; MAX_TOTAL_ZONES],
    pub len: usize,
}

impl Default for FrameZones {
    fn default() -> Self {
        Self {
            counts: [0; 4],
            brightness: None,
            pixels: [Rgb8::default(); MAX_TOTAL_ZONES],
            len: 0,
        }
    }
}

impl FrameZones {
    /// Create an empty frame with the given per-side zone counts.
    pub fn with_counts(counts: [u8; 4]) -> Result<Self, ProtocolError> {
        let len = validate_counts(counts)?;
        Ok(Self {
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

/// Query response (also returned as the payload of an `Ack`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub brightness: u8,
    pub geometry: Geometry,
}

/// Decoded protocol message.
///
/// `Message` is intentionally stack-allocated (`no_std`, no heap); the frame
/// variant is larger than the command variants by design.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message {
    Frame(FrameZones),
    SetBrightness(u8),
    SetGeometry(Geometry),
    SetRender(RenderSettings),
    GetStatus,
    /// Optional status payload: `GetStatus` replies carry status, other acks
    /// have an empty payload.
    Ack(Option<Status>),
    Nack(NackCode),
}

impl Message {
    /// Wire type identifier of this message.
    pub const fn kind(&self) -> u8 {
        match self {
            Self::Frame(_) => kind::FRAME,
            Self::SetBrightness(_) => kind::SET_BRIGHTNESS,
            Self::SetGeometry(_) => kind::SET_GEOMETRY,
            Self::GetStatus => kind::GET_STATUS,
            Self::Ack(_) => kind::ACK,
            Self::Nack(_) => kind::NACK,
            Self::SetRender(_) => kind::SET_RENDER,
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

fn encode_payload(msg: &Message, out: &mut [u8]) -> Result<usize, ProtocolError> {
    match msg {
        Message::Frame(frame) => {
            let expected = validate_counts(frame.counts)?;
            if expected != frame.len || frame.len > MAX_TOTAL_ZONES {
                return Err(ProtocolError::InvalidPayload);
            }
            if let Some(brightness) = frame.brightness {
                if brightness > 100 {
                    return Err(ProtocolError::InvalidBrightness(brightness));
                }
            }
            let payload_len = 4 + frame.len * 3 + usize::from(frame.brightness.is_some());
            if payload_len > MAX_PAYLOAD {
                return Err(ProtocolError::PayloadTooLarge(payload_len));
            }
            if out.len() < payload_len {
                return Err(ProtocolError::BufferTooSmall);
            }
            out[..4].copy_from_slice(&frame.counts);
            let mut pos = 4;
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
        Message::SetBrightness(brightness) => {
            if *brightness > 100 {
                return Err(ProtocolError::InvalidBrightness(*brightness));
            }
            if out.is_empty() {
                return Err(ProtocolError::BufferTooSmall);
            }
            out[0] = *brightness;
            Ok(1)
        }
        Message::SetGeometry(geometry) => {
            if out.len() < 5 {
                return Err(ProtocolError::BufferTooSmall);
            }
            out[..4].copy_from_slice(&geometry.counts());
            out[4] = geometry.flags();
            Ok(5)
        }
        Message::SetRender(settings) => {
            if !settings.is_valid() {
                return Err(ProtocolError::InvalidRenderSettings);
            }
            if out.len() < 3 {
                return Err(ProtocolError::BufferTooSmall);
            }
            out[..2].copy_from_slice(&settings.gamma_x100.to_le_bytes());
            out[2] = settings.saturation;
            Ok(3)
        }
        Message::GetStatus => Ok(0),
        Message::Ack(status) => match status {
            None => Ok(0),
            Some(status) => {
                if status.brightness > 100 {
                    return Err(ProtocolError::InvalidBrightness(status.brightness));
                }
                if out.len() < 6 {
                    return Err(ProtocolError::BufferTooSmall);
                }
                out[0] = status.brightness;
                out[1..5].copy_from_slice(&status.geometry.counts());
                out[5] = status.geometry.flags();
                Ok(6)
            }
        },
        Message::Nack(code) => {
            if out.is_empty() {
                return Err(ProtocolError::BufferTooSmall);
            }
            out[0] = code.0;
            Ok(1)
        }
    }
}

fn decode_payload(kind_id: u8, payload: &[u8]) -> Result<Message, ProtocolError> {
    match kind_id {
        kind::FRAME => {
            if payload.len() < 4 {
                return Err(ProtocolError::InvalidPayload);
            }
            let counts = [payload[0], payload[1], payload[2], payload[3]];
            let total = validate_counts(counts)?;
            let pixel_bytes = total * 3;
            let rest = payload.len() - 4;
            if rest != pixel_bytes && rest != pixel_bytes + 1 {
                return Err(ProtocolError::InvalidPayload);
            }
            let mut frame = FrameZones {
                counts,
                len: total,
                ..FrameZones::default()
            };
            let mut pos = 4;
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
            if payload.len() != 1 {
                return Err(ProtocolError::InvalidPayload);
            }
            if payload[0] > 100 {
                return Err(ProtocolError::InvalidBrightness(payload[0]));
            }
            Ok(Message::SetBrightness(payload[0]))
        }
        kind::SET_GEOMETRY => {
            if payload.len() != 5 {
                return Err(ProtocolError::InvalidPayload);
            }
            let counts = [payload[0], payload[1], payload[2], payload[3]];
            if payload[4] & !0x1F != 0 {
                return Err(ProtocolError::InvalidPayload);
            }
            Ok(Message::SetGeometry(Geometry::from_counts_and_flags(
                counts, payload[4],
            )))
        }
        kind::SET_RENDER => {
            if payload.len() != 3 {
                return Err(ProtocolError::InvalidPayload);
            }
            let settings = RenderSettings {
                gamma_x100: u16::from_le_bytes([payload[0], payload[1]]),
                saturation: payload[2],
            };
            if !settings.is_valid() {
                return Err(ProtocolError::InvalidRenderSettings);
            }
            Ok(Message::SetRender(settings))
        }
        kind::GET_STATUS => {
            if !payload.is_empty() {
                return Err(ProtocolError::InvalidPayload);
            }
            Ok(Message::GetStatus)
        }
        kind::ACK => match payload.len() {
            0 => Ok(Message::Ack(None)),
            6 => {
                if payload[0] > 100 {
                    return Err(ProtocolError::InvalidBrightness(payload[0]));
                }
                if payload[5] & !0x1F != 0 {
                    return Err(ProtocolError::InvalidPayload);
                }
                let geometry = Geometry::from_counts_and_flags(
                    [payload[1], payload[2], payload[3], payload[4]],
                    payload[5],
                );
                Ok(Message::Ack(Some(Status {
                    brightness: payload[0],
                    geometry,
                })))
            }
            _ => Err(ProtocolError::InvalidPayload),
        },
        kind::NACK => {
            if payload.len() != 1 {
                return Err(ProtocolError::InvalidPayload);
            }
            Ok(Message::Nack(NackCode(payload[0])))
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
    let payload_len = match msg {
        Message::Frame(frame) => {
            validate_counts(frame.counts)?;
            4 + frame.len * 3 + usize::from(frame.brightness.is_some())
        }
        Message::SetBrightness(_) => 1,
        Message::SetGeometry(_) => 5,
        Message::SetRender(_) => 3,
        Message::GetStatus => 0,
        Message::Ack(None) => 0,
        Message::Ack(Some(_)) => 6,
        Message::Nack(_) => 1,
    };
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

    fn sample_frame() -> FrameZones {
        let mut frame = FrameZones::with_counts([3, 2, 1, 0]).unwrap();
        for (i, px) in frame.pixels_mut().iter_mut().enumerate() {
            *px = Rgb8::new((i * 10) as u8, (i * 20) as u8, (i * 30) as u8);
        }
        frame
    }

    fn encode(msg: &Message, seq: u16) -> ([u8; MAX_FRAME_LEN], usize) {
        let mut buf = [0u8; MAX_FRAME_LEN];
        let len = encode_message(msg, seq, &mut buf).unwrap();
        (buf, len)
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
        let mut bright_frame = sample_frame();
        bright_frame.brightness = Some(65);
        let geometry = Geometry {
            top: 32,
            right: 18,
            bottom: 32,
            left: 18,
            reverse_top: true,
            reverse_right: false,
            reverse_bottom: true,
            reverse_left: false,
            serpentine: true,
        };
        let cases = [
            Message::Frame(sample_frame()),
            Message::Frame(bright_frame),
            Message::SetBrightness(80),
            Message::SetGeometry(geometry),
            Message::SetRender(RenderSettings {
                gamma_x100: 220,
                saturation: 120,
            }),
            Message::GetStatus,
            Message::Ack(None),
            Message::Ack(Some(Status {
                brightness: 50,
                geometry,
            })),
            Message::Nack(NackCode::BAD_CRC),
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
    fn header_layout_is_little_endian() {
        let (buf, len) = encode(&Message::SetBrightness(42), 0xBEEF);
        assert_eq!(&buf[0..2], b"AL");
        assert_eq!(buf[2], VERSION);
        assert_eq!(buf[3], kind::SET_BRIGHTNESS);
        assert_eq!(&buf[4..6], &[0xEF, 0xBE]);
        assert_eq!(&buf[6..8], &[1, 0]);
        assert_eq!(buf[8], 42);
        assert_eq!(len, 8 + 1 + 2);
    }

    #[test]
    fn frame_payload_layout_without_brightness() {
        let mut frame = FrameZones::with_counts([1, 0, 0, 0]).unwrap();
        frame.pixels[0] = Rgb8::new(1, 2, 3);
        let (buf, len) = encode(&Message::Frame(frame), 1);
        assert_eq!(&buf[8..15], &[1, 0, 0, 0, 1, 2, 3]);
        assert_eq!(u16::from_le_bytes([buf[6], buf[7]]), 7);
        assert_eq!(len, HEADER_LEN + 7 + CRC_LEN);
    }

    #[test]
    fn frame_payload_layout_with_brightness() {
        let mut frame = FrameZones::with_counts([1, 0, 0, 0]).unwrap();
        frame.pixels[0] = Rgb8::new(1, 2, 3);
        frame.brightness = Some(77);
        let (buf, len) = encode(&Message::Frame(frame), 1);
        assert_eq!(&buf[8..16], &[1, 0, 0, 0, 1, 2, 3, 77]);
        assert_eq!(u16::from_le_bytes([buf[6], buf[7]]), 8);
        assert_eq!(len, HEADER_LEN + 8 + CRC_LEN);
    }

    #[test]
    fn max_zone_frame_roundtrip() {
        let counts = [64, 64, 64, 0];
        assert_eq!(
            counts.iter().map(|&c| c as usize).sum::<usize>(),
            MAX_TOTAL_ZONES
        );
        let mut frame = FrameZones::with_counts(counts).unwrap();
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
    fn max_wire_buffer_fits_largest_frame() {
        let counts = [64, 64, 64, 0];
        let frame = FrameZones::with_counts(counts).unwrap();
        let (buf, len) = encode(&Message::Frame(frame), 0);
        assert!(len < MAX_FRAME_LEN);
        assert!(decode_message(&buf[..len]).is_ok());
    }

    #[test]
    fn encode_detects_small_buffers() {
        let mut small = [0u8; 9];
        assert_eq!(
            encode_message(&Message::SetBrightness(10), 0, &mut small),
            Err(ProtocolError::BufferTooSmall)
        );
        let mut tiny = [0u8; 4];
        assert_eq!(
            encode_message(&Message::GetStatus, 0, &mut tiny),
            Err(ProtocolError::BufferTooSmall)
        );
        let mut exact = [0u8; 10];
        assert_eq!(encode_message(&Message::GetStatus, 0, &mut exact), Ok(10));
        let mut frame = FrameZones::with_counts([1, 0, 0, 0]).unwrap();
        frame.pixels[0] = Rgb8::new(1, 1, 1);
        let mut short_payload = [0u8; 12];
        assert_eq!(
            encode_message(&Message::Frame(frame), 0, &mut short_payload),
            Err(ProtocolError::BufferTooSmall)
        );
        let mut short_geo = [0u8; 10];
        assert_eq!(
            encode_message(
                &Message::SetGeometry(Geometry::default()),
                0,
                &mut short_geo
            ),
            Err(ProtocolError::BufferTooSmall)
        );
        let mut short_render = [0u8; 10];
        assert_eq!(
            encode_message(
                &Message::SetRender(RenderSettings::default()),
                0,
                &mut short_render
            ),
            Err(ProtocolError::BufferTooSmall)
        );
    }

    #[test]
    fn encode_validation_errors() {
        assert_eq!(
            encode_message(&Message::SetBrightness(101), 0, &mut [0u8; 32]),
            Err(ProtocolError::InvalidBrightness(101))
        );
        assert_eq!(
            encode_message(
                &Message::SetRender(RenderSettings {
                    gamma_x100: 10,
                    saturation: 100
                }),
                0,
                &mut [0u8; 32]
            ),
            Err(ProtocolError::InvalidRenderSettings)
        );
        assert_eq!(
            encode_message(
                &Message::SetRender(RenderSettings {
                    gamma_x100: 220,
                    saturation: 201
                }),
                0,
                &mut [0u8; 32]
            ),
            Err(ProtocolError::InvalidRenderSettings)
        );
        assert_eq!(
            encode_message(
                &Message::Ack(Some(Status {
                    brightness: 101,
                    geometry: Geometry::default()
                })),
                0,
                &mut [0u8; 32]
            ),
            Err(ProtocolError::InvalidBrightness(101))
        );

        let mut frame = FrameZones::with_counts([1, 0, 0, 0]).unwrap();
        frame.len = 0;
        assert_eq!(
            encode_message(&Message::Frame(frame), 0, &mut [0u8; 32]),
            Err(ProtocolError::InvalidPayload)
        );

        frame = FrameZones::with_counts([1, 0, 0, 0]).unwrap();
        frame.brightness = Some(101);
        assert_eq!(
            encode_message(&Message::Frame(frame), 0, &mut [0u8; 32]),
            Err(ProtocolError::InvalidBrightness(101))
        );

        let bogus = FrameZones {
            counts: [65, 0, 0, 0],
            ..FrameZones::default()
        };
        assert_eq!(
            encode_message(&Message::Frame(bogus), 0, &mut [0u8; 32]),
            Err(ProtocolError::TooManyZones)
        );
    }

    #[test]
    fn frame_helpers() {
        let mut frame = FrameZones::with_counts([2, 1, 0, 0]).unwrap();
        assert_eq!(frame.total(), 3);
        assert_eq!(frame.side_offset(0), 0);
        assert_eq!(frame.side_offset(1), 2);
        assert_eq!(frame.side_offset(2), 3);
        assert_eq!(frame.side_offset(4), 3);
        assert_eq!(frame.side_offset(99), 3);
        assert_eq!(frame.zone(0, 0), Some(Rgb8::default()));
        assert_eq!(frame.zone(0, 2), None);
        assert_eq!(frame.zone(2, 0), None);
        assert_eq!(frame.zone(4, 0), None);
        assert!(frame.set_zone(1, 0, Rgb8::new(9, 8, 7)));
        assert!(!frame.set_zone(4, 0, Rgb8::new(1, 1, 1)));
        assert!(!frame.set_zone(0, 5, Rgb8::new(1, 1, 1)));
        assert_eq!(frame.zone(1, 0), Some(Rgb8::new(9, 8, 7)));
        frame.reset([0, 0, 0, 2]).unwrap();
        assert_eq!(frame.total(), 2);
        assert_eq!(frame.pixels(), &[Rgb8::default(), Rgb8::default()]);
        assert_eq!(
            frame.reset([64, 64, 64, 1]),
            Err(ProtocolError::TooManyZones)
        );
        assert_eq!(
            FrameZones::with_counts([65, 0, 0, 0]),
            Err(ProtocolError::TooManyZones)
        );
    }

    #[test]
    fn geometry_helpers() {
        let geo = Geometry {
            top: 32,
            right: 18,
            bottom: 30,
            left: 16,
            reverse_top: true,
            reverse_right: true,
            reverse_bottom: true,
            reverse_left: true,
            serpentine: true,
        };
        assert_eq!(geo.flags(), 0x1F);
        assert_eq!(geo.counts(), [32, 18, 30, 16]);
        assert_eq!(geo.total_leds(), 96);
        assert_eq!(
            Geometry::from_counts_and_flags(geo.counts(), geo.flags()),
            geo
        );
        let empty = Geometry::default();
        assert_eq!(empty.flags(), 0);
        assert_eq!(render_defaults(), RenderSettings::default());
    }

    fn render_defaults() -> RenderSettings {
        RenderSettings {
            gamma_x100: 220,
            saturation: 100,
        }
    }

    #[test]
    fn decode_errors_head() {
        assert_eq!(decode_message(&[]), Err(ProtocolError::Truncated));
        assert_eq!(
            decode_message(b"XX1234567890"),
            Err(ProtocolError::InvalidMagic)
        );

        let (buf, len) = encode(&Message::GetStatus, 1);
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
        let (mut buf, len) = encode(&Message::GetStatus, 7);
        buf[2] = 2;
        let crc = crc16_ccitt(&buf[..len - 2]);
        buf[len - 2..len].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(
            decode_message(&buf[..len]),
            Err(ProtocolError::UnsupportedVersion(2))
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

        let len = build(kind::FRAME, &[0, 0], &mut buf);
        assert_eq!(
            decode_message(&buf[..len]),
            Err(ProtocolError::InvalidPayload)
        );

        let len = build(kind::FRAME, &[1, 0, 0, 0, 1, 2], &mut buf);
        assert_eq!(
            decode_message(&buf[..len]),
            Err(ProtocolError::InvalidPayload)
        );

        let len = build(kind::FRAME, &[1, 0, 0, 0, 1, 2, 3, 101], &mut buf);
        assert_eq!(
            decode_message(&buf[..len]),
            Err(ProtocolError::InvalidBrightness(101))
        );

        let len = build(kind::FRAME, &[65, 0, 0, 0], &mut buf);
        assert_eq!(
            decode_message(&buf[..len]),
            Err(ProtocolError::TooManyZones)
        );

        let len = build(kind::SET_BRIGHTNESS, &[], &mut buf);
        assert_eq!(
            decode_message(&buf[..len]),
            Err(ProtocolError::InvalidPayload)
        );

        let len = build(kind::SET_BRIGHTNESS, &[101], &mut buf);
        assert_eq!(
            decode_message(&buf[..len]),
            Err(ProtocolError::InvalidBrightness(101))
        );

        let len = build(kind::SET_GEOMETRY, &[1, 2, 3], &mut buf);
        assert_eq!(
            decode_message(&buf[..len]),
            Err(ProtocolError::InvalidPayload)
        );

        let len = build(kind::SET_GEOMETRY, &[1, 2, 3, 4, 0x20], &mut buf);
        assert_eq!(
            decode_message(&buf[..len]),
            Err(ProtocolError::InvalidPayload)
        );

        let len = build(kind::SET_RENDER, &[220, 0], &mut buf);
        assert_eq!(
            decode_message(&buf[..len]),
            Err(ProtocolError::InvalidPayload)
        );

        let len = build(kind::SET_RENDER, &[10, 0, 100], &mut buf);
        assert_eq!(
            decode_message(&buf[..len]),
            Err(ProtocolError::InvalidRenderSettings)
        );

        let len = build(kind::GET_STATUS, &[0], &mut buf);
        assert_eq!(
            decode_message(&buf[..len]),
            Err(ProtocolError::InvalidPayload)
        );

        let len = build(kind::ACK, &[0, 0, 0], &mut buf);
        assert_eq!(
            decode_message(&buf[..len]),
            Err(ProtocolError::InvalidPayload)
        );

        let len = build(kind::ACK, &[101, 0, 0, 0, 0, 0], &mut buf);
        assert_eq!(
            decode_message(&buf[..len]),
            Err(ProtocolError::InvalidBrightness(101))
        );

        let len = build(kind::ACK, &[50, 0, 0, 0, 0, 0x20], &mut buf);
        assert_eq!(
            decode_message(&buf[..len]),
            Err(ProtocolError::InvalidPayload)
        );

        let len = build(kind::NACK, &[], &mut buf);
        assert_eq!(
            decode_message(&buf[..len]),
            Err(ProtocolError::InvalidPayload)
        );

        let len = build(99, &[], &mut buf);
        assert_eq!(
            decode_message(&buf[..len]),
            Err(ProtocolError::InvalidType(99))
        );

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
    fn stream_decoder_handles_fragmentation_and_garbage() {
        let mut stream = StreamDecoder::new();
        stream.push(b"garbage");
        assert_eq!(stream.next_frame(), Ok(None));
        stream.push(b"AL");
        assert_eq!(stream.next_frame(), Ok(None));
        let (buf1, len1) = encode(&Message::SetBrightness(10), 1);
        let (buf2, len2) = encode(&Message::GetStatus, 2);
        let mut wire = [0u8; 64];
        wire[..len1].copy_from_slice(&buf1[..len1]);
        wire[len1..len1 + len2].copy_from_slice(&buf2[..len2]);
        for &byte in &wire[..len1 + len2] {
            stream.push(&[byte]);
            if let Ok(Some((seq, msg))) = stream.next_frame() {
                if seq == 1 {
                    assert_eq!(msg, Message::SetBrightness(10));
                } else {
                    assert_eq!(seq, 2);
                    assert_eq!(msg, Message::GetStatus);
                }
            }
        }
        assert_eq!(stream.next_frame(), Ok(None));
        assert_eq!(stream.buffered(), 0);
    }

    #[test]
    fn stream_decoder_resyncs_after_crc_error() {
        let mut stream = StreamDecoder::new();
        let (mut bad, bad_len) = encode(&Message::SetBrightness(10), 1);
        bad[bad_len - 1] ^= 0x55;
        let (good, good_len) = encode(&Message::SetBrightness(55), 2);
        stream.push(&bad[..bad_len]);
        assert_eq!(stream.next_frame(), Err(ProtocolError::CrcMismatch));
        // The remaining bytes of the bad frame are garbage until next magic.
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
        assert_eq!(found, Some((2, Message::SetBrightness(55))));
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
        let (buf, len) = encode(&Message::GetStatus, 9);
        let mut big = [0u8; MAX_FRAME_LEN + 100];
        let split = big.len() - len;
        big[..split].fill(b'x');
        big[split..].copy_from_slice(&buf[..len]);
        stream.clear();
        stream.push(&big);
        assert_eq!(stream.next_frame().unwrap(), Some((9, Message::GetStatus)));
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
            ProtocolError::InvalidRenderSettings,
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
