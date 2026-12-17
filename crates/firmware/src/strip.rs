//! WS2812/SK6812 strip output on the ESP32-C6 RMT peripheral.
//!
//! Ported from the proven spike driver. Bit timing follows the official
//! ESP-IDF example (`examples/peripherals/rmt/led_strip/led_strip_encoder.c`):
//! a composite RMT encoder chains a bytes encoder (MSB-first, the caller must
//! supply pixels already in GRB byte order) and a copy encoder emitting the
//! reset/latch code (50 us low).
//!
//! ## Timing
//!
//! RMT resolution 10 MHz (100 ns ticks) derived from the 40 MHz XTAL source,
//! which the driver divides by an exact prescaler of 4 (XTAL is stable, unlike
//! RC_FAST, and WS2812 timing tolerances are tight):
//!
//! - bit 0: 300 ns high, 900 ns low
//! - bit 1: 900 ns high, 300 ns low
//! - reset: two 25 us low symbols (50 us total, per the WS2812B datasheet)

use enumset::EnumSet;
use esp_idf_svc::hal::gpio::{AnyOutputPin, OutputPin, PinId};
use esp_idf_svc::hal::rmt::config::{MemoryAccess, TransmitConfig, TxChannelConfig};
use esp_idf_svc::hal::rmt::encoder::{
    BytesEncoder, BytesEncoderConfig, CopyEncoder, Encoder, EncoderState, RmtChannelHandle,
};
use esp_idf_svc::hal::rmt::{ClockSource, PinState, Pulse, PulseTicks, Symbol, TxChannelDriver};
use esp_idf_svc::hal::sys::EspError;
use esp_idf_svc::hal::units::Hertz;

/// RMT tick resolution for the strip channel (10 MHz -> 100 ns ticks).
const RESOLUTION: Hertz = Hertz(10_000_000);

/// Bit 0: 300 ns high, 900 ns low (3 + 9 ticks at 10 MHz).
const BIT0_HIGH_TICKS: u16 = 3;
const BIT0_LOW_TICKS: u16 = 9;
/// Bit 1: 900 ns high, 300 ns low.
const BIT1_HIGH_TICKS: u16 = 9;
const BIT1_LOW_TICKS: u16 = 3;
/// Reset symbol: 25 us low each, two symbols -> 50 us total latch time.
const RESET_TICKS: u16 = 250;

/// Composite encoder: pixel bytes + trailing reset code.
struct Ws2812Encoder {
    bytes: BytesEncoder,
    copy: CopyEncoder,
    /// 0 = encoding data bytes, 1 = encoding the reset code.
    phase: u8,
    reset: [Symbol; 1],
}

impl Ws2812Encoder {
    fn new() -> Result<Self, EspError> {
        let bit0 = Symbol::new(
            Pulse::new(PinState::High, PulseTicks::new(BIT0_HIGH_TICKS)?),
            Pulse::new(PinState::Low, PulseTicks::new(BIT0_LOW_TICKS)?),
        );
        let bit1 = Symbol::new(
            Pulse::new(PinState::High, PulseTicks::new(BIT1_HIGH_TICKS)?),
            Pulse::new(PinState::Low, PulseTicks::new(BIT1_LOW_TICKS)?),
        );
        let bytes = BytesEncoder::with_config(&BytesEncoderConfig {
            bit0,
            bit1,
            // WS2812 shifts MSB first; the caller provides GRB-ordered bytes.
            msb_first: true,
            ..Default::default()
        })?;
        let copy = CopyEncoder::new()?;
        let low = Pulse::new(PinState::Low, PulseTicks::new(RESET_TICKS)?);
        Ok(Self {
            bytes,
            copy,
            phase: 0,
            reset: [Symbol::new(low, low)],
        })
    }
}

impl Encoder for Ws2812Encoder {
    type Item = u8;

    fn encode(
        &mut self,
        handle: &mut RmtChannelHandle,
        data: &[u8],
    ) -> (usize, EnumSet<EncoderState>) {
        let mut state = EnumSet::empty();
        let mut encoded = 0;

        if self.phase == 0 {
            let (written, session) = self.bytes.encode(handle, data);
            encoded += written;
            if session.contains(EncoderState::Complete) {
                self.phase = 1;
            }
            if session.contains(EncoderState::MemFull) {
                state |= session;
                return (encoded, state);
            }
        }

        // Phase 1 (also reached by fall-through once the bytes are done).
        let (written, session) = self.copy.encode(handle, &self.reset[..]);
        encoded += written;
        if session.contains(EncoderState::Complete) {
            self.phase = 0;
            state |= EncoderState::Complete;
        }
        if session.contains(EncoderState::MemFull) {
            state |= session;
        }

        (encoded, state)
    }

    fn reset(&mut self) -> Result<(), EspError> {
        self.bytes.reset()?;
        self.copy.reset()?;
        self.phase = 0;
        Ok(())
    }
}

/// WS2812/SK6812 strip output on a single RMT TX channel.
pub struct Strip {
    channel: TxChannelDriver<'static>,
    transmit: TransmitConfig,
}

impl Strip {
    /// Bind the strip to `gpio` (the strip's DIN line).
    ///
    /// # Safety contract
    ///
    /// The caller must ensure at most one [`Strip`] per GPIO at any time; the
    /// pin handle is created from a raw pin id without a runtime guard. The
    /// app tracks strip GPIOs itself and recreates this object when a strip
    /// config moves the pin.
    pub fn on_pin(gpio: PinId) -> Result<Self, EspError> {
        // SAFETY: single-owner contract above; TxChannelDriver keeps the pin
        // claimed for the lifetime of this driver.
        let pin = unsafe { AnyOutputPin::steal(gpio) };
        Self::new(pin)
    }

    /// Bind the strip to `data_pin` (the strip's DIN line).
    pub fn new(data_pin: impl OutputPin + 'static) -> Result<Self, EspError> {
        let channel = TxChannelDriver::new(
            data_pin,
            &TxChannelConfig {
                // XTAL (40 MHz) divides exactly to the 10 MHz resolution.
                clock_source: ClockSource::XTAL,
                resolution: RESOLUTION,
                // ESP32-C6 RMT channels own 48 words of memory each; asking
                // for more (the hal default is 64) makes a channel occupy its
                // neighbour's block, leaving no free TX channel for a second
                // strip. Keep the block at the hardware maximum.
                memory_access: MemoryAccess::Indirect {
                    memory_block_symbols: 48,
                },
                ..Default::default()
            },
        )?;
        Ok(Self {
            channel,
            transmit: TransmitConfig::default(),
        })
    }

    /// Render one frame and block until the strip has latched it.
    ///
    /// `pixels_grb` is a flat stream of 3 bytes per LED in **G, R, B** order.
    pub fn render(&mut self, pixels_grb: &[u8]) -> Result<(), EspError> {
        let encoder = Ws2812Encoder::new()?;
        self.channel
            .send_and_wait(encoder, pixels_grb, &self.transmit)
    }
}
