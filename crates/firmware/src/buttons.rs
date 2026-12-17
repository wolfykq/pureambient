//! Button inputs: GPIO polling with debouncing.
//!
//! Buttons are wired between a GPIO and GND (active low, internal pull-up),
//! exactly as documented in the protocol's `ButtonSpec`. The host pushes the
//! whole button table via `SetButtons`; the firmware rebuilds its pin drivers
//! from it. A press is reported exactly once, after the raw level has been
//! stable-low for the button's own debounce window (see `Debouncer` in
//! `ambylight-strip-logic`).
//!
//! One press is reported per [`Buttons::poll`] call; holding several buttons
//! at the same instant is not supported (no press queue — the main loop polls
//! far faster than a human can press).

use ambylight_protocol::{ButtonSpec, SetButtons, MAX_BUTTONS};
use ambylight_strip_logic::Debouncer;
use esp_idf_svc::hal::gpio::{AnyInputPin, Input, PinDriver, Pull};
use esp_idf_svc::hal::sys::{EspError, ESP_ERR_INVALID_ARG};

/// One accepted button press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Press {
    /// Index of the button in the table pushed by the host.
    pub index: usize,
    /// The button's configuration as pushed by the host.
    pub spec: ButtonSpec,
}

/// Debounced button table.
pub struct Buttons {
    specs: [Option<ButtonSpec>; MAX_BUTTONS],
    pins: [Option<PinDriver<'static, Input>>; MAX_BUTTONS],
    debouncers: [Option<Debouncer>; MAX_BUTTONS],
    count: usize,
}

impl Buttons {
    pub const fn new() -> Self {
        Self {
            specs: [const { None }; MAX_BUTTONS],
            pins: [const { None }; MAX_BUTTONS],
            debouncers: [const { None }; MAX_BUTTONS],
            count: 0,
        }
    }

    /// Replace the whole button table.
    ///
    /// Old pins are released before the new ones are created, so a GPIO can
    /// move between buttons. Duplicate GPIOs in one table are rejected: the
    /// pin handle would otherwise be created twice for the same pad.
    pub fn apply(&mut self, set: &SetButtons) -> Result<(), EspError> {
        let entries = set.entries();

        // Reject duplicate GPIOs (the protocol does not check this).
        for (i, a) in entries.iter().enumerate() {
            for b in &entries[i + 1..] {
                if a.gpio == b.gpio {
                    log::error!("buttons: duplicate gpio {} in button table", a.gpio);
                    return Err(EspError::from_infallible::<ESP_ERR_INVALID_ARG>());
                }
            }
        }

        // Release the previous table first.
        self.pins = [const { None }; MAX_BUTTONS];
        self.debouncers = [const { None }; MAX_BUTTONS];
        self.specs = [const { None }; MAX_BUTTONS];
        self.count = 0;

        for (i, spec) in entries.iter().enumerate().take(MAX_BUTTONS) {
            let pin = match PinDriver::input(unsafe { AnyInputPin::steal(spec.gpio) }, Pull::Up) {
                Ok(pin) => pin,
                Err(err) => {
                    log::error!("buttons: gpio {}: {}", spec.gpio, err);
                    return Err(err);
                }
            };
            self.pins[i] = Some(pin);
            self.debouncers[i] = Some(Debouncer::new(spec.debounce_ms));
            self.specs[i] = Some(*spec);
            self.count += 1;
        }

        for (i, spec) in self.specs.iter().enumerate().take(self.count) {
            if let Some(spec) = spec {
                log::info!(
                    "buttons: slot {} gpio {} action 0x{:02x} strip {}",
                    i,
                    spec.gpio,
                    spec.action_id,
                    spec.strip_id
                );
            }
        }

        Ok(())
    }

    /// Poll all buttons; returns the first press accepted since the last call.
    pub fn poll(&mut self, now_ms: u32) -> Option<Press> {
        for i in 0..self.count {
            let (Some(pin), Some(debouncer), Some(spec)) =
                (&self.pins[i], &mut self.debouncers[i], &self.specs[i])
            else {
                continue;
            };
            // Active low: high level means released, low means pressed.
            let released = pin.is_high();
            if debouncer.poll(released, now_ms) {
                return Some(Press {
                    index: i,
                    spec: *spec,
                });
            }
        }
        None
    }
}
