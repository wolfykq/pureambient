//! Control loop and per-strip state machine.
//!
//! The app owns everything: the USB link, the strip table, the optional
//! ST7789 display, the button table and the NVS store. `main` only boots the
//! esp-idf runtime and calls [`App::run`].
//!
//! Behaviour mirrors the host-side `ModeEngine` semantics (see
//! `ambylight-core`): the mode registry is `[ambilight, static, off]`,
//! `next_mode`/`prev_mode` cycle through it, `toggle` remembers the last
//! non-off mode, brightness steps by 10 and clamps to 0..=100. Every state
//! change is persisted to NVS and reflected on the display.
//!
//! The `mode` button action cannot be applied locally — its target mode lives
//! in the host configuration — so the press is reported as a `ButtonEvent`
//! and the host answers with a `SetMode` message.

use ambylight_protocol::{
    action, display as proto_display, mode, mode_tag, ButtonEvent, Hello, HelloAck, Message,
    NackCode, SetButtons, SetDisplay, SetMode, StatusReport, StripConfig, StripStatus, ALL_STRIPS,
    MAX_BUTTONS, MAX_STRIPS, MAX_TOTAL_ZONES, VERSION,
};
use ambylight_strip_logic::{current_limit_scale, physical_pos, Pipeline, Rgb};
use esp_idf_svc::hal::{
    delay::FreeRtos,
    gpio::{AnyIOPin, AnyOutputPin, PinDriver},
    peripherals::Peripherals,
    spi::{
        config::{Config as SpiConfig, DriverConfig, MODE_0},
        SpiSingleDeviceDriver,
    },
    sys::EspError,
    units::Hertz,
};

use crate::buttons::{Buttons, Press};
use crate::display::{Geometry, St7789, BLACK, BLUE, GREEN, RED, WHITE};
use crate::link::Link;
use crate::store::{State, Store};
use crate::strip::Strip;

/// Firmware version announced in `Hello`.
const FW_MAJOR: u8 = 0;
const FW_MINOR: u8 = 2;
const FW_PATCH: u8 = 0;

/// Mode registry order, identical to the host `MODES` list.
const MODE_REGISTRY: [u8; 3] = [mode::AMBI_LIGHT, mode::STATIC, mode::OFF];

/// Brightness delta applied by `brightness_up`/`brightness_down`.
const BRIGHTNESS_STEP: u8 = 10;

/// Default brightness for a freshly configured strip.
const DEFAULT_BRIGHTNESS: u8 = 100;

/// Display refresh period in ms (the panel only changes on state changes;
/// the periodic redraw is just a cheap watchdog against SPI glitches).
const DISPLAY_REFRESH_MS: u32 = 200;

/// How often `Hello` is re-sent while unacknowledged, and afterwards as a
/// keep-alive so a restarted host always sees a fresh handshake.
const HELLO_RESEND_MS: u32 = 5_000;

/// Main loop tick in ms.
const LOOP_TICK_MS: u32 = 5;

/// GPIOs reserved by the board itself: display BL/RST/DC/CS/SCK/MOSI and the
/// hardwired USB D-/D+. A strip config may never claim them.
const RESERVED_GPIOS: [u8; 8] = [0, 1, 2, 3, 6, 7, 12, 13];

/// Largest usable GPIO on the ESP32-C6 SuperMini (25..=30 are flash pins).
const MAX_GPIO: u8 = 24;

// Display wiring of the board: SPI2 (SCK=6, MOSI=7), CS=3, DC=2, RST=1,
// BL=0 — see `App::new`, where the typed pin handles are moved into
// `init_display`.

/// Text drawing scale in display pixels per font pixel.
const TEXT_SCALE: u16 = 2;

/// Whether a GPIO id can host a strip data line.
fn gpio_usable(gpio: u8) -> bool {
    gpio <= MAX_GPIO && !RESERVED_GPIOS.contains(&gpio)
}

/// Wall-clock milliseconds, wrapping every ~49 days (fine for the
/// debouncer, which uses `wrapping_sub`).
fn now_ms() -> u32 {
    // SAFETY: `esp_timer_get_time` only reads a monotonic counter.
    (unsafe { esp_idf_svc::hal::sys::esp_timer_get_time() } / 1000) as u32
}

/// Per-strip runtime state: configuration, RMT driver, colour pipeline and
/// everything a button or a host command can mutate.
struct StripRuntime {
    config: StripConfig,
    driver: Strip,
    pipeline: Pipeline,
    /// Current mode id (registry value; anything else renders as off).
    mode_id: u8,
    /// Brightness percent 0..=100.
    brightness: u8,
    /// Colour used while the strip is in `static` mode.
    static_color: Rgb,
    /// Last non-off mode, for `toggle` memory.
    toggle_prev: u8,
    /// Rendered frame buffer in GRB order, one entry per physical LED.
    buffer: [u8; MAX_TOTAL_ZONES * 3],
}

impl StripRuntime {
    fn new(config: StripConfig, driver: Strip) -> Self {
        Self {
            config,
            driver,
            pipeline: Pipeline::new(config.gamma_x100, config.saturation),
            mode_id: mode::AMBI_LIGHT,
            brightness: DEFAULT_BRIGHTNESS,
            static_color: Rgb::new(255, 255, 255),
            toggle_prev: mode::AMBI_LIGHT,
            buffer: [0; MAX_TOTAL_ZONES * 3],
        }
    }

    /// Total number of physical LEDs in the configuration.
    fn total_leds(&self) -> usize {
        self.config.counts.iter().map(|c| *c as usize).sum()
    }

    /// Re-render the strip according to its current mode. `ambilight` is
    /// driven by incoming frames and returns here unchanged.
    fn render(&mut self) {
        match self.mode_id {
            mode::AMBI_LIGHT => return,
            mode::STATIC => {
                let cur_scale = current_limit_scale(self.total_leds());
                let rgb = self
                    .pipeline
                    .process(self.static_color, self.brightness, cur_scale);
                for i in 0..self.total_leds() {
                    let o = i * 3;
                    self.buffer[o] = rgb.g;
                    self.buffer[o + 1] = rgb.r;
                    self.buffer[o + 2] = rgb.b;
                }
            }
            _ => {
                // `off` and unknown modes: all LEDs dark.
                let total = self.total_leds() * 3;
                self.buffer[..total].fill(0);
            }
        }
        if let Err(err) = self.driver.render(&self.buffer[..self.total_leds() * 3]) {
            log::error!("strip {}: render failed: {err:?}", self.config.strip_id);
        }
    }
}

/// Firmware application: link + strips + display + buttons + persistence.
pub struct App<'d> {
    link: Link,
    buttons: Buttons,
    store: Store,
    strips: [Option<StripRuntime>; MAX_STRIPS],
    display: Option<St7789<'d>>,
    /// Whether the display is powered (host said `none` → backlight off).
    display_enabled: bool,
    next_hello_ms: u32,
    next_display_ms: u32,
}

impl<'d> App<'d> {
    /// Boot everything: USB link, NVS store, restored strips, display.
    pub fn new() -> Result<Self, EspError> {
        let peripherals = Peripherals::take()?;

        // Move the board-specific peripherals out one by one: the USB pins
        // feed the link, the SPI pins feed the display.
        let usb_serial = peripherals.usb_serial;
        let usb_d_min = peripherals.pins.gpio12;
        let usb_d_plus = peripherals.pins.gpio13;
        let spi2 = peripherals.spi2;
        let disp_sck = peripherals.pins.gpio6;
        let disp_mosi = peripherals.pins.gpio7;
        let disp_cs = peripherals.pins.gpio3;
        let disp_dc = peripherals.pins.gpio2;
        let disp_rst = peripherals.pins.gpio1;
        let disp_bl = peripherals.pins.gpio0;

        let link = Link::new(usb_serial, usb_d_min, usb_d_plus)?;
        let display = Self::init_display(
            spi2, disp_sck, disp_mosi, disp_cs, disp_dc, disp_rst, disp_bl,
        );

        let store = Store::open()?;
        let mut strips: [Option<StripRuntime>; MAX_STRIPS] = [const { None }; MAX_STRIPS];

        // Restore persisted strip configurations; a corrupt or conflicting
        // blob is skipped rather than booting with garbage.
        for id in 0..MAX_STRIPS as u8 {
            let Some(config) = store.load_strip_config(id) else {
                continue;
            };
            if Self::gpio_taken(&strips, config.gpio, id) {
                log::error!(
                    "strip {id}: gpio {} conflicts with another strip",
                    config.gpio
                );
                continue;
            }
            match Strip::on_pin(config.gpio) {
                Ok(driver) => {
                    strips[id as usize] = Some(StripRuntime::new(config, driver));
                    log::info!("restored strip {id} on gpio {}", config.gpio);
                }
                Err(err) => log::error!("strip {id}: cannot bind gpio {}: {err:?}", config.gpio),
            }
        }

        // Restore persisted mode/brightness.
        if let Some(state) = store.load_state() {
            for (id, slot) in strips.iter_mut().enumerate() {
                if let Some(rt) = slot {
                    rt.brightness = state.brightness[id].clamp(0, 100);
                    if state.mode_id != 0 {
                        rt.mode_id = state.mode_id;
                    }
                    rt.render();
                }
            }
        }

        Ok(Self {
            link,
            buttons: Buttons::new(),
            store,
            strips,
            display,
            display_enabled: true,
            next_hello_ms: 0,
            next_display_ms: 0,
        })
    }

    /// Bring up the ST7789 panel. Returns `None` when the panel cannot be
    /// initialised — the strips keep working without a display.
    #[allow(clippy::too_many_arguments)]
    fn init_display(
        spi2: esp_idf_svc::hal::spi::SPI2<'static>,
        sck: esp_idf_svc::hal::gpio::Gpio6<'static>,
        mosi: esp_idf_svc::hal::gpio::Gpio7<'static>,
        cs_pin: esp_idf_svc::hal::gpio::Gpio3<'static>,
        dc_pin: esp_idf_svc::hal::gpio::Gpio2<'static>,
        rst_pin: esp_idf_svc::hal::gpio::Gpio1<'static>,
        bl_pin: esp_idf_svc::hal::gpio::Gpio0<'static>,
    ) -> Option<St7789<'static>> {
        let device = match SpiSingleDeviceDriver::new_single(
            spi2,
            sck,
            mosi,
            None::<AnyIOPin<'static>>,
            None::<AnyOutputPin<'static>>,
            &DriverConfig::new(),
            &SpiConfig::new()
                .baudrate(Hertz(40_000_000))
                .data_mode(MODE_0)
                .write_only(true),
        ) {
            Ok(device) => device,
            Err(err) => {
                log::error!("display: SPI setup failed: {err:?}");
                return None;
            }
        };
        let cs = match PinDriver::output(cs_pin.degrade_output()) {
            Ok(cs) => cs,
            Err(err) => {
                log::error!("display: CS pin failed: {err:?}");
                return None;
            }
        };
        let dc = PinDriver::output(dc_pin.degrade_output()).ok()?;
        let rst = PinDriver::output(rst_pin.degrade_output()).ok()?;
        let bl = PinDriver::output(bl_pin.degrade_output()).ok()?;

        let mut tft = St7789::new(device, cs, dc, rst, bl, Geometry::default());
        if let Err(err) = tft.init() {
            log::error!("display: ST7789 init failed: {err:?}");
            return None;
        }
        // Power up dark, then show the state on the first redraw.
        if tft.backlight_off().is_err() {
            log::error!("display: backlight off failed");
        }
        if let Err(err) = tft.fill_rect(0, 0, tft.width(), tft.height(), BLACK) {
            log::error!("display: initial clear failed: {err:?}");
        }
        log::info!("display: ST7789 ready");
        Some(tft)
    }

    /// Whether `gpio` is already claimed by another strip slot.
    fn gpio_taken(strips: &[Option<StripRuntime>; MAX_STRIPS], gpio: u8, slot: u8) -> bool {
        strips.iter().enumerate().any(|(id, rt)| {
            id as u8 != slot && rt.as_ref().is_some_and(|rt| rt.config.gpio == gpio)
        })
    }

    /// Run the control loop forever.
    pub fn run(&mut self) -> ! {
        self.send_hello();
        loop {
            let now = now_ms();
            if now >= self.next_hello_ms {
                self.send_hello();
            }
            while let Some((seq, msg)) = self.link.poll() {
                self.handle(seq, msg);
            }
            if let Some(press) = self.buttons.poll(now) {
                self.handle_press(press);
            }
            if now >= self.next_display_ms {
                self.render_display();
            }
            FreeRtos::delay_ms(LOOP_TICK_MS);
        }
    }

    fn send_hello(&mut self) {
        self.next_hello_ms = now_ms() + HELLO_RESEND_MS;
        let hello = Hello {
            proto_version: VERSION,
            fw_major: FW_MAJOR,
            fw_minor: FW_MINOR,
            fw_patch: FW_PATCH,
            max_strips: MAX_STRIPS as u8,
            max_leds: MAX_TOTAL_ZONES as u16,
            display_model_count: 1,
            display_models: [proto_display::ST7789, 0, 0, 0],
            button_count: MAX_BUTTONS as u8,
        };
        let seq = self.link.next_seq();
        if let Err(err) = self.link.send(seq, &Message::Hello(hello)) {
            log::warn!("hello send failed: {err:?}");
        }
    }

    // ------------------------------------------------------------------
    // Message handling
    // ------------------------------------------------------------------

    fn handle(&mut self, seq: u16, msg: Message) {
        match msg {
            Message::HelloAck(ack) => self.on_hello_ack(ack),
            Message::SetStripConfig(config) => self.on_set_config(seq, config),
            Message::Frame(frame) => self.on_frame(seq, frame),
            Message::SetMode(set) => self.on_set_mode(seq, set),
            Message::SetBrightness {
                strip_id,
                brightness,
            } => self.on_set_brightness(seq, strip_id, brightness),
            Message::SetDisplay(set) => self.on_set_display(seq, set),
            Message::SetButtons(set) => self.on_set_buttons(seq, set),
            Message::GetStatus(id) => self.on_get_status(seq, id),
            // Replies to ESP-originated messages are not part of the
            // protocol; anything else arriving here is noise.
            _ => log::debug!("ignoring message {msg:?}"),
        }
    }

    fn ack(&mut self, seq: u16) {
        if let Err(err) = self.link.send(seq, &Message::Ack(None)) {
            log::warn!("ack send failed: {err:?}");
        }
    }

    fn nack(&mut self, seq: u16, code: NackCode) {
        log::warn!("nack {code:?} for seq {seq}");
        if let Err(err) = self.link.send(seq, &Message::Nack(code)) {
            log::warn!("nack send failed: {err:?}");
        }
    }

    fn on_hello_ack(&mut self, ack: HelloAck) {
        if ack.proto_version != VERSION {
            log::error!(
                "host protocol version {} != firmware {}; expecting disconnect",
                ack.proto_version,
                VERSION
            );
        } else {
            log::info!("host acknowledged handshake");
        }
        self.set_display_power(ack.display_model != proto_display::NONE);
    }

    fn on_set_config(&mut self, seq: u16, config: StripConfig) {
        if !gpio_usable(config.gpio) {
            log::error!("strip {}: gpio {} unusable", config.strip_id, config.gpio);
            self.nack(seq, NackCode::INVALID_PAYLOAD);
            return;
        }
        let slot = config.strip_id as usize;
        if Self::gpio_taken(&self.strips, config.gpio, config.strip_id) {
            log::error!(
                "strip {}: gpio {} already claimed by another strip",
                config.strip_id,
                config.gpio
            );
            self.nack(seq, NackCode::INVALID_PAYLOAD);
            return;
        }

        // Same pin and same strip: keep the RMT driver and mutate in place.
        if let Some(rt) = self.strips[slot].as_mut() {
            if rt.config.gpio == config.gpio {
                rt.config = config;
                rt.pipeline = Pipeline::new(config.gamma_x100, config.saturation);
                if let Err(err) = self.store.save_strip_config(&config) {
                    log::error!("nvs: strip {} config save failed: {err:?}", config.strip_id);
                }
                rt.render();
                self.persist_state();
                self.render_display();
                self.ack(seq);
                return;
            }
        }

        // Otherwise (re)build the driver on the new pin, carrying over the
        // user-visible state.
        let carry = self.strips[slot].as_ref().map(|old| {
            (
                old.mode_id,
                old.brightness,
                old.static_color,
                old.toggle_prev,
            )
        });
        let driver = match Strip::on_pin(config.gpio) {
            Ok(driver) => driver,
            Err(err) => {
                log::error!(
                    "strip {}: RMT bind failed on gpio {}: {err:?}",
                    config.strip_id,
                    config.gpio
                );
                self.nack(seq, NackCode::UNSUPPORTED);
                return;
            }
        };
        let mut rt = StripRuntime::new(config, driver);
        if let Some((mode_id, brightness, static_color, toggle_prev)) = carry {
            rt.mode_id = mode_id;
            rt.brightness = brightness;
            rt.static_color = static_color;
            rt.toggle_prev = toggle_prev;
        }
        self.strips[slot] = Some(rt);
        if let Err(err) = self.store.save_strip_config(&config) {
            log::error!("nvs: strip {} config save failed: {err:?}", config.strip_id);
        }
        if let Some(rt) = self.strips[slot].as_mut() {
            rt.render();
        }
        self.persist_state();
        self.render_display();
        self.ack(seq);
    }

    fn on_frame(&mut self, seq: u16, frame: ambylight_protocol::FrameZones) {
        let slot = frame.strip_id as usize;
        let Some(rt) = self.strips[slot].as_mut() else {
            self.nack(seq, NackCode::UNKNOWN_STRIP);
            return;
        };
        if rt.mode_id != mode::AMBI_LIGHT {
            // `off`/`static` ignore frames; the host must switch the mode.
            return;
        }
        let total = frame.counts.iter().map(|c| *c as usize).sum::<usize>();
        let cur_scale = current_limit_scale(total);
        let brightness = frame.brightness.unwrap_or(rt.brightness);

        rt.buffer.fill(0);
        let mut zone = 0usize;
        for side in 0..4 {
            for k in 0..frame.counts[side] as usize {
                let Some(pos) = physical_pos(
                    side,
                    k,
                    frame.counts,
                    rt.config.chain,
                    rt.config.reverse_flags,
                ) else {
                    continue;
                };
                let rgb = rt
                    .pipeline
                    .process(frame.pixels[zone + k], brightness, cur_scale);
                let o = pos * 3;
                rt.buffer[o] = rgb.g;
                rt.buffer[o + 1] = rgb.r;
                rt.buffer[o + 2] = rgb.b;
                zone += 1;
            }
        }
        if let Err(err) = rt.driver.render(&rt.buffer[..total * 3]) {
            log::error!("strip {}: frame render failed: {err:?}", rt.config.strip_id);
        }
    }

    fn on_set_mode(&mut self, seq: u16, set: SetMode) {
        if !MODE_REGISTRY.contains(&set.mode_id) {
            self.nack(seq, NackCode::MODE_NOT_SUPPORTED);
            return;
        }
        let mut targets = [0u8; MAX_STRIPS];
        let Some(count) = self.collect_targets(set.strip_id, &mut targets) else {
            self.nack(seq, NackCode::UNKNOWN_STRIP);
            return;
        };
        for &slot in targets[..count].iter() {
            let Some(rt) = self.strips[slot as usize].as_mut() else {
                continue;
            };
            if rt.mode_id != mode::OFF {
                rt.toggle_prev = rt.mode_id;
            }
            rt.mode_id = set.mode_id;
            if set.mode_id == mode::STATIC {
                if let Some(color) = set
                    .params
                    .find(mode_tag::COLOR)
                    .and_then(ambylight_protocol::Tlv::as_color)
                {
                    rt.static_color = color;
                }
            }
            rt.render();
        }
        self.persist_state();
        self.render_display();
        self.ack(seq);
    }

    fn on_set_brightness(&mut self, seq: u16, strip_id: u8, brightness: u8) {
        // The decoder rejects `ALL_STRIPS` here; be defensive anyway.
        let mut targets = [0u8; MAX_STRIPS];
        let Some(count) = self.collect_targets(strip_id, &mut targets) else {
            self.nack(seq, NackCode::UNKNOWN_STRIP);
            return;
        };
        let brightness = brightness.min(100);
        for &slot in targets[..count].iter() {
            if let Some(rt) = self.strips[slot as usize].as_mut() {
                rt.brightness = brightness;
                rt.render();
            }
        }
        self.persist_state();
        self.render_display();
        self.ack(seq);
    }

    fn on_set_display(&mut self, seq: u16, set: SetDisplay) {
        match set.model_id {
            proto_display::NONE => {
                self.set_display_power(false);
                self.ack(seq);
            }
            proto_display::ST7789 => {
                if !(1..=320).contains(&set.width) || !(1..=400).contains(&set.height) {
                    self.nack(seq, NackCode::INVALID_PAYLOAD);
                    return;
                }
                if let Some(tft) = self.display.as_mut() {
                    // Centre narrower panels in the 240-px controller.
                    let colstart = if set.width >= 240 {
                        0
                    } else {
                        (240 - set.width) / 2
                    };
                    tft.set_geometry(Geometry {
                        width: set.width,
                        height: set.height,
                        colstart,
                    });
                }
                self.set_display_power(true);
                self.render_display();
                self.ack(seq);
            }
            _ => self.nack(seq, NackCode::UNSUPPORTED_MODEL),
        }
    }

    fn on_set_buttons(&mut self, seq: u16, set: SetButtons) {
        match self.buttons.apply(&set) {
            Ok(()) => self.ack(seq),
            Err(err) => {
                log::error!("buttons: rejected config: {err:?}");
                self.nack(seq, NackCode::INVALID_PAYLOAD);
            }
        }
    }

    fn on_get_status(&mut self, seq: u16, strip_id: u8) {
        let mut report = StatusReport::default();
        if strip_id == ALL_STRIPS {
            for rt in self.strips.iter().flatten() {
                let n = report.len as usize;
                report.entries[n] = StripStatus {
                    strip_id: rt.config.strip_id,
                    mode_id: rt.mode_id,
                    brightness: rt.brightness,
                    counts: rt.config.counts,
                    chain: rt.config.chain,
                    reverse_flags: rt.config.reverse_flags,
                };
                report.len += 1;
            }
        } else {
            let Some(rt) = self.strips[strip_id as usize].as_ref() else {
                self.nack(seq, NackCode::UNKNOWN_STRIP);
                return;
            };
            report.entries[0] = StripStatus {
                strip_id: rt.config.strip_id,
                mode_id: rt.mode_id,
                brightness: rt.brightness,
                counts: rt.config.counts,
                chain: rt.config.chain,
                reverse_flags: rt.config.reverse_flags,
            };
            report.len = 1;
        }
        if let Err(err) = self.link.send(seq, &Message::Ack(Some(report))) {
            log::warn!("status send failed: {err:?}");
        }
    }

    // ------------------------------------------------------------------
    // Buttons
    // ------------------------------------------------------------------

    fn handle_press(&mut self, press: Press) {
        let Press { index, spec } = press;
        let mut targets = [0u8; MAX_STRIPS];
        let count = self
            .collect_targets(spec.strip_id, &mut targets)
            .unwrap_or(0);

        match spec.action_id {
            action::NEXT_MODE | action::PREV_MODE => {
                let delta: i32 = if spec.action_id == action::NEXT_MODE {
                    1
                } else {
                    -1
                };
                for &slot in targets[..count].iter() {
                    if let Some(rt) = self.strips[slot as usize].as_mut() {
                        rt.mode_id = Self::cycle_mode(rt.mode_id, delta);
                        rt.render();
                    }
                }
            }
            action::BRIGHTNESS_UP | action::BRIGHTNESS_DOWN => {
                let delta: i32 = if spec.action_id == action::BRIGHTNESS_UP {
                    BRIGHTNESS_STEP as i32
                } else {
                    -(BRIGHTNESS_STEP as i32)
                };
                for &slot in targets[..count].iter() {
                    if let Some(rt) = self.strips[slot as usize].as_mut() {
                        rt.brightness = Self::step_brightness(rt.brightness, delta);
                        rt.render();
                    }
                }
            }
            action::TOGGLE => {
                for &slot in targets[..count].iter() {
                    if let Some(rt) = self.strips[slot as usize].as_mut() {
                        if rt.mode_id != mode::OFF {
                            rt.toggle_prev = rt.mode_id;
                            rt.mode_id = mode::OFF;
                        } else if rt.toggle_prev != 0 {
                            rt.mode_id = rt.toggle_prev;
                        } else {
                            rt.mode_id = mode::AMBI_LIGHT;
                        }
                        rt.render();
                    }
                }
            }
            action::OFF => {
                for &slot in targets[..count].iter() {
                    if let Some(rt) = self.strips[slot as usize].as_mut() {
                        if rt.mode_id != mode::OFF {
                            rt.toggle_prev = rt.mode_id;
                        }
                        rt.mode_id = mode::OFF;
                        rt.render();
                    }
                }
            }
            // `mode` targets a mode known only to the host; the press is
            // reported and the host answers with `SetMode`.
            _ => {}
        }

        self.persist_state();
        self.render_display();
        self.send_button_event(index as u8, spec.action_id, spec.strip_id);
    }

    fn send_button_event(&mut self, button_id: u8, action_id: u8, strip_id: u8) {
        let event = Message::ButtonEvent(ButtonEvent {
            button_id,
            action_id,
            strip_id,
        });
        let seq = self.link.next_seq();
        if let Err(err) = self.link.send(seq, &event) {
            log::warn!("button event send failed: {err:?}");
        }
    }

    /// Cycle through the mode registry; unknown current modes start at 0.
    fn cycle_mode(current: u8, delta: i32) -> u8 {
        let idx = MODE_REGISTRY
            .iter()
            .position(|&m| m == current)
            .unwrap_or(0) as i32;
        let len = MODE_REGISTRY.len() as i32;
        let next = (idx + delta).rem_euclid(len);
        MODE_REGISTRY[next as usize]
    }

    /// Clamp brightness into 0..=100 after a step.
    fn step_brightness(current: u8, delta: i32) -> u8 {
        let value = current as i32 + delta;
        value.clamp(0, 100) as u8
    }

    // ------------------------------------------------------------------
    // Helpers
    // ------------------------------------------------------------------

    /// Strip slots a `strip_id` (or `ALL_STRIPS`) refers to, written into
    /// `out`. Returns the count, or `None` when the id names an
    /// unconfigured strip.
    fn collect_targets(&self, strip_id: u8, out: &mut [u8; MAX_STRIPS]) -> Option<usize> {
        if strip_id == ALL_STRIPS {
            let mut count = 0;
            for (id, rt) in self.strips.iter().enumerate() {
                if rt.is_some() {
                    out[count] = id as u8;
                    count += 1;
                }
            }
            (count > 0).then_some(count)
        } else {
            self.strips[strip_id as usize].is_some().then(|| {
                out[0] = strip_id;
                1
            })
        }
    }

    fn persist_state(&self) {
        let mut state = State::new();
        for (id, rt) in self.strips.iter().enumerate() {
            if let Some(rt) = rt {
                state.brightness[id] = rt.brightness;
                if state.mode_id == 0 {
                    state.mode_id = rt.mode_id;
                }
            }
        }
        if let Err(err) = self.store.save_state(&state) {
            log::error!("nvs: state save failed: {err:?}");
        }
    }

    fn set_display_power(&mut self, on: bool) {
        self.display_enabled = on;
        if let Some(tft) = self.display.as_mut() {
            let result = if on {
                tft.backlight_on()
            } else {
                tft.backlight_off()
            };
            if let Err(err) = result {
                log::error!(
                    "display: backlight {} failed: {err:?}",
                    if on { "on" } else { "off" }
                );
            }
        }
    }

    fn render_display(&mut self) {
        self.next_display_ms = now_ms() + DISPLAY_REFRESH_MS;
        let Some(tft) = self.display.as_mut() else {
            return;
        };
        if !self.display_enabled {
            return;
        }
        let width = tft.width();
        let height = tft.height();
        if let Err(err) = tft.fill_rect(0, 0, width, height, BLACK) {
            log::error!("display: clear failed: {err:?}");
            return;
        }

        // Show the first configured strip's mode; strips normally share one.
        let Some(rt) = self.strips.iter().flatten().next() else {
            return;
        };
        let (name, color) = match rt.mode_id {
            mode::AMBI_LIGHT => ("AMBI", BLUE),
            mode::STATIC => ("STATIC", GREEN),
            mode::OFF => ("OFF", RED),
            _ => ("??", WHITE),
        };
        let _ = draw_text(tft, name, 4, 12, TEXT_SCALE, color);
        draw_brightness(tft, rt.brightness, 4, height - 26, TEXT_SCALE);

        // Brightness bar under the label.
        let bar_x = 4u16;
        let bar_y = height - 12;
        let bar_w = width - 8;
        if bar_w > 0 {
            let filled = bar_w * rt.brightness as u16 / 100;
            if filled > 0 {
                let _ = tft.fill_rect(bar_x, bar_y, filled, 8, GREEN);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Minimal 3x5 font (enough for mode names and brightness digits)
// ---------------------------------------------------------------------------

/// Glyph rows, top to bottom; bit 2 = left pixel, bit 0 = right pixel.
fn glyph(c: u8) -> Option<[u8; 5]> {
    Some(match c {
        b'A' => [2, 5, 7, 5, 5],
        b'B' => [6, 5, 6, 5, 6],
        b'C' => [3, 4, 4, 4, 3],
        b'F' => [7, 4, 6, 4, 4],
        b'I' => [7, 2, 2, 2, 7],
        b'L' => [4, 4, 4, 4, 7],
        b'M' => [5, 7, 7, 5, 5],
        b'O' => [7, 5, 5, 5, 7],
        b'R' => [6, 5, 6, 5, 5],
        b'S' => [3, 4, 2, 1, 6],
        b'T' => [7, 2, 2, 2, 2],
        b'0' => [7, 5, 5, 5, 7],
        b'1' => [2, 6, 2, 2, 7],
        b'2' => [7, 1, 7, 4, 7],
        b'3' => [7, 1, 3, 1, 7],
        b'4' => [5, 5, 7, 1, 1],
        b'5' => [7, 4, 7, 1, 7],
        b'6' => [7, 4, 7, 5, 7],
        b'7' => [7, 1, 1, 1, 1],
        b'8' => [7, 5, 7, 5, 7],
        b'9' => [7, 5, 7, 1, 7],
        b'%' => [5, 1, 2, 4, 5],
        b'?' => [3, 5, 1, 0, 0],
        b' ' => [0, 0, 0, 0, 0],
        _ => return None,
    })
}

/// Draw `text` at (x, y) with `scale` pixels per font pixel.
fn draw_text(
    tft: &mut St7789,
    text: &str,
    x: u16,
    y: u16,
    scale: u16,
    color: u16,
) -> Result<(), EspError> {
    let mut cursor = x;
    for ch in text.chars() {
        if let Some(rows) = glyph(ch as u8) {
            for (row, bits) in rows.iter().enumerate() {
                for col in 0..3u16 {
                    if bits & (1 << (2 - col)) != 0 {
                        tft.fill_rect(
                            cursor + col * scale,
                            y + row as u16 * scale,
                            scale,
                            scale,
                            color,
                        )?;
                    }
                }
            }
        }
        cursor += 4 * scale;
    }
    Ok(())
}

/// Draw a brightness value as digits followed by `%`.
fn draw_brightness(tft: &mut St7789, value: u8, x: u16, y: u16, scale: u16) {
    let hundreds = value / 100;
    let tens = value / 10 % 10;
    let ones = value % 10;
    let mut cursor = x;
    let mut started = false;
    for digit in [hundreds, tens, ones] {
        if digit == 0 && !started {
            continue;
        }
        started = true;
        if let Some(rows) = glyph(b'0' + digit) {
            for (row, bits) in rows.iter().enumerate() {
                for col in 0..3u16 {
                    if bits & (1 << (2 - col)) != 0 {
                        let _ = tft.fill_rect(
                            cursor + col * scale,
                            y + row as u16 * scale,
                            scale,
                            scale,
                            WHITE,
                        );
                    }
                }
            }
        }
        cursor += 4 * scale;
    }
    // Percent sign.
    if let Some(rows) = glyph(b'%') {
        for (row, bits) in rows.iter().enumerate() {
            for col in 0..3u16 {
                if bits & (1 << (2 - col)) != 0 {
                    let _ = tft.fill_rect(
                        cursor + col * scale,
                        y + row as u16 * scale,
                        scale,
                        scale,
                        WHITE,
                    );
                }
            }
        }
    }
}
