//! USB serial transport: frame decoding, replies and the ESP-originated
//! message sequence counter.
//!
//! The host drives the conversation: it connects, receives `Hello`, answers
//! with `HelloAck` and then pushes `SetStripConfig`/`SetButtons`. This module
//! owns nothing but bytes — the control loop (see `app`) decides which message
//! to send and when.
//!
//! USB D-/D+ are hardwired to GPIO12/13 on the ESP32-C6 SuperMini board.

use ambylight_protocol::{encode_message, Message, StreamDecoder};
use esp_idf_svc::hal::sys::EspError;
use esp_idf_svc::hal::usb_serial::{
    UsbDMinGpio, UsbDPlusGpio, UsbSerialConfig, UsbSerialDriver, USB_SERIAL,
};

/// USB read buffer. `StreamDecoder` reassembles frames internally, so the
/// read buffer only has to drain the driver ring buffer promptly; 512 B keeps
/// the stack footprint small.
const READ_BUF: usize = 512;

/// Reply buffer: the largest reply is `Ack(Some(StatusReport))` with two
/// records = 8 (header) + 2*14 + 2 (CRC) = 38 bytes; 64 leaves headroom.
const REPLY_BUF: usize = 64;

/// Worst-case USB write timeout in ticks (CDC flow control should never make
/// us wait this long; the value only bounds a stuck host).
const WRITE_TIMEOUT_TICKS: u32 = 1000;

/// USB serial link with frame stream decoder and reply encoder.
pub struct Link {
    usb: UsbSerialDriver<'static>,
    decoder: StreamDecoder,
    read_buf: [u8; READ_BUF],
    reply_buf: [u8; REPLY_BUF],
    /// Sequence counter for ESP-originated messages (`Hello`, `ButtonEvent`).
    out_seq: u16,
}

impl Link {
    /// Set up the USB Serial/JTAG peripheral on the board's hardwired pins.
    ///
    /// USB D-/D+ are GPIO12/13 on the ESP32-C6 SuperMini; the caller takes
    /// them out of [`Peripherals`](esp_idf_svc::hal::peripherals::Peripherals).
    pub fn new(
        usb_serial: USB_SERIAL<'static>,
        d_min: UsbDMinGpio<'static>,
        d_plus: UsbDPlusGpio<'static>,
    ) -> Result<Self, EspError> {
        let usb = UsbSerialDriver::new(
            usb_serial,
            d_min,
            d_plus,
            &UsbSerialConfig::new()
                .tx_buffer_size(512)
                .rx_buffer_size(1024),
        )?;
        Ok(Self {
            usb,
            decoder: StreamDecoder::new(),
            read_buf: [0u8; READ_BUF],
            reply_buf: [0u8; REPLY_BUF],
            out_seq: 0,
        })
    }

    /// Non-blocking poll of the USB RX ring.
    ///
    /// Returns the next complete frame, or `None` when no frame is ready.
    /// Malformed frames are logged and skipped (the decoder resynchronises on
    /// the next magic sequence); random bytes must never panic the firmware.
    ///
    /// The decoder is checked even when the USB ring is empty: several frames
    /// can arrive in one USB transfer, and the previous call may have left
    /// complete frames buffered inside the decoder.
    pub fn poll(&mut self) -> Option<(u16, Message)> {
        match self.usb.read(&mut self.read_buf, 0) {
            Ok(0) | Err(_) => self.next_frame(),
            Ok(n) => {
                self.decoder.push(&self.read_buf[..n]);
                self.next_frame()
            }
        }
    }

    fn next_frame(&mut self) -> Option<(u16, Message)> {
        loop {
            match self.decoder.next_frame() {
                Ok(Some(frame)) => return Some(frame),
                Ok(None) => return None,
                Err(e) => {
                    // Malformed frame: the decoder already consumed the bytes
                    // needed to resynchronise; nothing else to do.
                    log::warn!("discarding malformed frame: {e:?}");
                }
            }
        }
    }

    /// Encode `msg` with `seq` and write it to the host.
    pub fn send(&mut self, seq: u16, msg: &Message) -> Result<(), EspError> {
        match encode_message(msg, seq, &mut self.reply_buf) {
            Ok(n) => self
                .usb
                .write(&self.reply_buf[..n], WRITE_TIMEOUT_TICKS)
                .map(|_| ()),
            Err(e) => {
                log::error!("cannot encode reply {msg:?}: {e:?}");
                // ESP_FAIL is guaranteed non-zero, so `from` always yields
                // Some here.
                match EspError::from(esp_idf_svc::hal::sys::ESP_FAIL) {
                    Some(err) => Err(err),
                    None => unreachable!("ESP_FAIL is never ESP_OK"),
                }
            }
        }
    }

    /// Next sequence number for an ESP-originated message.
    pub fn next_seq(&mut self) -> u16 {
        self.out_seq = self.out_seq.wrapping_add(1);
        self.out_seq
    }
}
