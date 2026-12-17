//! Minimal ST7789 SPI TFT driver for Ambylight.
//!
//! Hand-rolled init sequence ported from LovyanGFX `Panel_ST7789.hpp`
//! (list0) plus the reference board settings from Esp32Podsvetka:
//! - portrait, no rotation; MADCTL BGR set (panel wired as BGR)
//! - display inversion on (reference board `invert = true`)
//! - 16-bit RGB565 colour mode
//! - CGRAM offsets for the 170x320 panel: colstart=35, rowstart=0
//!   (confirmed against TFT_eSPI `ST7789_Rotation.h`)
//!
//! ## CS/DC strategy
//!
//! ST7789 needs CS asserted across the whole command+data group, with DC
//! toggling between the command byte and its data bytes. Every proven driver
//! (LovyanGFX, ESP-IDF's own `esp_lcd_panel_io_spi`, TFT_eSPI) does exactly
//! that. esp-idf-hal's hardware CS deasserts after every SPI transaction,
//! which would split each command from its parameters, so the SPI device is
//! created *without* a CS pin and CS is bit-banged here via `PinDriver`.

use esp_idf_svc::hal::{
    delay::FreeRtos,
    gpio::{Output, PinDriver},
    spi::SpiSingleDeviceDriver,
    sys::EspError,
};

// ---- ST7789 command codes ----------------------------------------------------

const CMD_SLPOUT: u8 = 0x11;
const CMD_INVON: u8 = 0x21;
const CMD_DISPON: u8 = 0x29;
const CMD_CASET: u8 = 0x2A;
const CMD_RASET: u8 = 0x2B;
const CMD_RAMWR: u8 = 0x2C;
const CMD_MADCTL: u8 = 0x36;
const CMD_COLMOD: u8 = 0x3A;
const CMD_IDMOFF: u8 = 0x38;
const CMD_RAMCTRL: u8 = 0xB0;
const CMD_GCTRL: u8 = 0xB7;
const CMD_VCOMS: u8 = 0xBB;
const CMD_LCMCTRL: u8 = 0xC0;
const CMD_VDVVRHEN: u8 = 0xC2;
const CMD_VRHS: u8 = 0xC3;
const CMD_VDVSET: u8 = 0xC4;
const CMD_PWCTRL1: u8 = 0xD0;
const CMD_PVGAMCTRL: u8 = 0xE0;
const CMD_NVGAMCTRL: u8 = 0xE1;

/// MADCTL: colour order BGR, no rotation/mirror bits (portrait).
const MADCTL_BGR: u8 = 0x08;

/// Panel geometry of the board the firmware ships with (1.9" ST7789, 170x320).
pub const DEFAULT_WIDTH: u16 = 170;
pub const DEFAULT_HEIGHT: u16 = 320;
/// CGRAM column offset for the 170-wide panel (TFT_eSPI: colstart 35).
pub const DEFAULT_COLSTART: u16 = 35;

// ---- colour helpers ----------------------------------------------------------

pub const fn rgb565(r: u8, g: u8, b: u8) -> u16 {
    ((r as u16 & 0x1F) << 11) | ((g as u16 & 0x3F) << 5) | (b as u16 & 0x1F)
}

pub const RED: u16 = rgb565(255, 0, 0);
pub const GREEN: u16 = rgb565(0, 255, 0);
pub const BLUE: u16 = rgb565(0, 0, 255);
pub const BLACK: u16 = rgb565(0, 0, 0);
pub const WHITE: u16 = rgb565(255, 255, 255);

// ---- driver -------------------------------------------------------------------

/// Panel geometry: logical size plus the CGRAM column offset.
pub struct Geometry {
    pub width: u16,
    pub height: u16,
    pub colstart: u16,
}

impl Default for Geometry {
    fn default() -> Self {
        Self {
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            colstart: DEFAULT_COLSTART,
        }
    }
}

/// ST7789 display driver.
///
/// Owns the SPI device (single-device mode, no hardware CS) and the
/// CS/DC/RST/BL pin drivers. The SPI bus is configured by the caller
/// (40 MHz, MODE 0). `Geometry` carries the usable panel size and the
/// CGRAM column offset of that panel variant.
pub struct St7789<'d> {
    device: SpiSingleDeviceDriver<'d>,
    cs: PinDriver<'d, Output>,
    dc: PinDriver<'d, Output>,
    rst: PinDriver<'d, Output>,
    bl: PinDriver<'d, Output>,
    geometry: Geometry,
}

impl<'d> St7789<'d> {
    pub fn new(
        device: SpiSingleDeviceDriver<'d>,
        cs: PinDriver<'d, Output>,
        dc: PinDriver<'d, Output>,
        rst: PinDriver<'d, Output>,
        bl: PinDriver<'d, Output>,
        geometry: Geometry,
    ) -> Self {
        Self {
            device,
            cs,
            dc,
            rst,
            bl,
            geometry,
        }
    }

    pub fn width(&self) -> u16 {
        self.geometry.width
    }

    pub fn height(&self) -> u16 {
        self.geometry.height
    }

    /// Change the panel geometry (used by `SetDisplay` for panels that differ
    /// from the shipped default). The next `fill_rect` picks it up; the caller
    /// must redraw after changing it.
    pub fn set_geometry(&mut self, geometry: Geometry) {
        self.geometry = geometry;
    }

    /// Send a command byte (DC low). CS is managed by the caller.
    fn cmd(&mut self, c: u8) -> Result<(), EspError> {
        self.dc.set_low()?;
        self.device.write(&[c])
    }

    /// Send data bytes (DC high). CS is managed by the caller.
    fn dat(&mut self, bytes: &[u8]) -> Result<(), EspError> {
        self.dc.set_high()?;
        self.device.write(bytes)
    }

    /// Standalone command, as one CS-asserted transaction.
    fn command(&mut self, c: u8) -> Result<(), EspError> {
        self.cs.set_low()?;
        self.cmd(c)?;
        self.cs.set_high()
    }

    /// Command + data bytes, as one CS-asserted transaction.
    fn cmd_data(&mut self, c: u8, bytes: &[u8]) -> Result<(), EspError> {
        self.cs.set_low()?;
        self.cmd(c)?;
        self.dat(bytes)?;
        self.cs.set_high()
    }

    /// Hardware reset + full init sequence. Call once at boot.
    pub fn init(&mut self) -> Result<(), EspError> {
        // CS idle-high, hardware reset pulse.
        self.cs.set_high()?;
        self.rst.set_low()?;
        FreeRtos::delay_ms(10);
        self.rst.set_high()?;
        FreeRtos::delay_ms(120);

        // Power/control + gamma block, verbatim from LovyanGFX Panel_ST7789
        // list0. PORCTRL (0xB2) and FRCTR2 (0xC6) are skipped there because
        // their values are panel-model specific.
        self.cmd_data(CMD_GCTRL, &[0x35])?;
        self.cmd_data(CMD_VCOMS, &[0x28])?;
        self.cmd_data(CMD_LCMCTRL, &[0x0C])?;
        self.cmd_data(CMD_VDVVRHEN, &[0x01, 0xFF])?;
        self.cmd_data(CMD_VRHS, &[0x10])?;
        self.cmd_data(CMD_VDVSET, &[0x20])?;
        self.cmd_data(CMD_PWCTRL1, &[0xA4, 0xA1])?;
        self.cmd_data(CMD_RAMCTRL, &[0x00, 0xC0])?;
        self.cmd_data(
            CMD_PVGAMCTRL,
            &[
                0xD0, 0x00, 0x02, 0x07, 0x0A, 0x28, 0x32, 0x44, 0x42, 0x06, 0x0E, 0x12, 0x14, 0x17,
            ],
        )?;
        self.cmd_data(
            CMD_NVGAMCTRL,
            &[
                0xD0, 0x00, 0x02, 0x07, 0x0A, 0x28, 0x31, 0x54, 0x47, 0x0E, 0x1C, 0x17, 0x1B, 0x1E,
            ],
        )?;

        // Exit sleep, then wait for the panel to settle.
        self.command(CMD_SLPOUT)?;
        FreeRtos::delay_ms(130);

        // Reference board config: inversion on, BGR order, portrait.
        self.command(CMD_INVON)?;
        self.cmd_data(CMD_MADCTL, &[MADCTL_BGR])?;
        self.cmd_data(CMD_COLMOD, &[0x55])?; // 16-bit RGB565

        self.command(CMD_IDMOFF)?;
        self.command(CMD_DISPON)?;

        // Full-panel address window; RAMWR stays armed for the pixel writes.
        self.cs.set_low()?;
        self.set_window(0, 0, self.width(), self.height())?;
        self.cs.set_high()?;

        Ok(())
    }

    pub fn backlight_on(&mut self) -> Result<(), EspError> {
        self.bl.set_high()
    }

    pub fn backlight_off(&mut self) -> Result<(), EspError> {
        self.bl.set_low()
    }

    /// Program the address window for subsequent pixel writes and arm RAMWR.
    /// The caller must hold CS low; it stays low for the pixel writes.
    /// Coordinates are panel coordinates; CGRAM offsets are added here.
    fn set_window(&mut self, x: u16, y: u16, w: u16, h: u16) -> Result<(), EspError> {
        if w == 0 || h == 0 {
            return Ok(());
        }
        let cx0 = x + self.geometry.colstart;
        let cx1 = cx0 + w - 1;
        let ry0 = y; // rowstart is 0 for this panel family
        let ry1 = ry0 + h - 1;
        self.cmd(CMD_CASET)?;
        self.dat(&[
            (cx0 >> 8) as u8,
            (cx0 & 0xFF) as u8,
            (cx1 >> 8) as u8,
            (cx1 & 0xFF) as u8,
        ])?;
        self.cmd(CMD_RASET)?;
        self.dat(&[
            (ry0 >> 8) as u8,
            (ry0 & 0xFF) as u8,
            (ry1 >> 8) as u8,
            (ry1 & 0xFF) as u8,
        ])?;
        self.cmd(CMD_RAMWR)
    }

    /// Fill a rectangular area with a colour. No allocation: pixels are
    /// streamed in 128-byte chunks inside a single CS-asserted transaction.
    pub fn fill_rect(
        &mut self,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        color: u16,
    ) -> Result<(), EspError> {
        if w == 0 || h == 0 {
            return Ok(());
        }
        self.cs.set_low()?;
        self.set_window(x, y, w, h)?;
        let hi = (color >> 8) as u8;
        let lo = (color & 0xFF) as u8;
        let total = (w as usize) * (h as usize) * 2;
        let mut buf = [0u8; 128];
        for (i, b) in buf.iter_mut().enumerate() {
            *b = if i % 2 == 0 { hi } else { lo };
        }
        let mut off = 0usize;
        while off < total {
            let n = buf.len().min(total - off);
            self.dat(&buf[..n])?;
            off += n;
        }
        self.cs.set_high()
    }
}
