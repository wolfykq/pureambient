//! Wire protocol shared between the Ambylight host daemon and ESP32 firmware.
//!
//! This crate is `no_std` and allocation-free so it can be linked into the
//! firmware crate without pulling in `std`-only dependencies.

#![no_std]
#![forbid(unsafe_code)]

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
