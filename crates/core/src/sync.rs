//! Full host→firmware state sync for (re)connects.
//!
//! After the `Hello`/`HelloAck` handshake the daemon pushes the entire
//! relevant configuration so the bridge is usable without any further host
//! interaction: display, per-strip wiring/mode/brightness, and the button
//! table. The firmware restores its own NVS state on boot, but the host is
//! the source of truth: a config changed while the bridge was offline must
//! reach the strips on the next connection.

use crate::config::{Config, DisplayConfig, StripConfig};
use crate::{modes, state};
use ambylight_protocol::{
    action, display, ButtonSpec, Message, SetButtons, SetDisplay, SetMode,
    StripConfig as ProtoStripConfig, Tlv, TlvList, ALL_STRIPS, MAX_BUTTONS, MAX_STRIPS, VERSION,
};

/// Display model string → wire id; `None` maps to "no display attached".
pub fn display_wire_model(model: &str) -> u8 {
    match model {
        "st7789" => display::ST7789,
        _ => display::NONE,
    }
}

/// Build the `HelloAck` payload for a config: protocol version, display
/// model, and the maximum number of strips the bridge supports.
pub fn hello_ack(config: &Config) -> ambylight_protocol::HelloAck {
    ambylight_protocol::HelloAck {
        proto_version: VERSION,
        display_model: display_wire_model(&config.display.model),
        max_strips: MAX_STRIPS as u8,
    }
}

/// Build the complete state push following a successful handshake.
///
/// Order: `SetDisplay` first (the panel exists before any strip config),
/// then per enabled strip `SetStripConfig` → `SetMode` → `SetBrightness`,
/// and finally `SetButtons`. Buttons reference strips by id, so they go
/// last; more than [`MAX_BUTTONS`] entries are silently truncated (the
/// config validation already caps the table).
pub fn esp_sync(config: &Config) -> Vec<Message> {
    let mut out = Vec::new();
    out.push(Message::SetDisplay(set_display(&config.display)));
    for (idx, strip) in config.strips.iter().enumerate() {
        let strip_id = strip.id.unwrap_or(idx as u8);
        if strip.enabled == Some(false) {
            continue;
        }
        out.push(Message::SetStripConfig(strip_config(idx, strip)));
        out.push(set_mode(strip_id, strip));
        out.push(Message::SetBrightness {
            strip_id,
            brightness: strip.brightness.unwrap_or(100),
        });
    }
    out.push(Message::SetButtons(set_buttons(config)));
    out
}

fn set_display(display: &DisplayConfig) -> SetDisplay {
    SetDisplay {
        model_id: display_wire_model(&display.model),
        width: display.width.unwrap_or(0),
        height: display.height.unwrap_or(0),
        params: TlvList::default(),
    }
}

fn strip_config(idx: usize, strip: &StripConfig) -> ProtoStripConfig {
    let leds = strip.leds.unwrap_or_default();
    let chain = strip.chain.as_deref().unwrap_or(&[
        crate::config::Side::Left,
        crate::config::Side::Top,
        crate::config::Side::Right,
        crate::config::Side::Bottom,
    ]);
    let mut chain_wire = [0u8; 4];
    for (position, side) in chain.iter().enumerate().take(4) {
        chain_wire[position] = side.index();
    }
    let gamma = strip.gamma.unwrap_or(2.2);
    let gamma_x100 = (gamma * 100.0).round().clamp(50.0, 500.0) as u16;
    ProtoStripConfig {
        strip_id: strip.id.unwrap_or(idx as u8),
        gpio: strip.gpio.unwrap_or(crate::config::DEFAULT_GPIO),
        counts: [leds.top, leds.right, leds.bottom, leds.left],
        chain: chain_wire,
        reverse_flags: strip.reverse.unwrap_or_default().flags(),
        gamma_x100,
        saturation: strip.saturation.unwrap_or(100).min(200),
    }
}

fn set_mode(strip_id: u8, strip: &StripConfig) -> Message {
    let mode_id =
        modes::mode_by_name(strip.mode.as_deref().unwrap_or("ambilight")).map_or(1, |m| m.id);
    let static_id = modes::mode_by_name("static").map_or(0, |m| m.id);
    let mut params = TlvList::default();
    if mode_id == static_id {
        if let Some(color) = strip
            .mode_params
            .as_ref()
            .and_then(|p| p.get("color"))
            .and_then(|value| state::parse_hex_color(value))
        {
            // The wire form cannot fail with a 3-byte colour value.
            let _ = params.push(Tlv::color(color));
        }
    }
    Message::SetMode(SetMode {
        strip_id,
        mode_id,
        params,
    })
}

fn set_buttons(config: &Config) -> SetButtons {
    let mut buttons = [ButtonSpec {
        gpio: 0,
        action_id: 0,
        strip_id: ALL_STRIPS,
        debounce_ms: 30,
    }; MAX_BUTTONS];
    let count = config.buttons.len().min(MAX_BUTTONS);
    for (slot, button) in config.buttons.iter().take(MAX_BUTTONS).enumerate() {
        buttons[slot] = ButtonSpec {
            gpio: button.gpio,
            action_id: modes::action_wire_id(&button.action).unwrap_or(action::TOGGLE),
            strip_id: button.strip.unwrap_or(ALL_STRIPS),
            debounce_ms: button.debounce_ms,
        };
    }
    SetButtons {
        count: count as u8,
        buttons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Reverse;

    #[test]
    fn sync_covers_display_strips_and_buttons() {
        let mut config = Config::default();
        config.validate().unwrap();
        config.display.model = "st7789".to_string();
        config.display.width = Some(170);
        config.display.height = Some(320);
        config.strips[0].monitor = Some("HDMI-A-1".to_string());
        config.strips[0].mode = Some("static".to_string());
        config.strips[0].mode_params = Some([("color".to_string(), "#ff8800".to_string())].into());
        config.buttons.push(crate::config::ButtonConfig {
            gpio: 14,
            action: "next_mode".to_string(),
            debounce_ms: 30,
            strip: None,
        });

        let messages = esp_sync(&config);
        // SetDisplay + per strip (config, mode, brightness) + SetButtons.
        assert_eq!(messages.len(), 5);
        assert!(
            matches!(&messages[0], Message::SetDisplay(d) if d.model_id == display::ST7789 && d.width == 170)
        );
        assert!(matches!(&messages[1], Message::SetStripConfig(_)));
        assert!(matches!(&messages[2], Message::SetMode(m) if m.mode_id == 2 && m.params.len == 1));
        assert!(matches!(
            &messages[3],
            Message::SetBrightness {
                brightness: 100,
                ..
            }
        ));
        assert!(matches!(&messages[4], Message::SetButtons(b) if b.count == 1));
    }

    #[test]
    fn disabled_strips_are_skipped() {
        let mut config = Config::default();
        config.validate().unwrap();
        config.strips[0].enabled = Some(false);
        let messages = esp_sync(&config);
        // Only SetDisplay + SetButtons remain.
        assert_eq!(messages.len(), 2);
    }

    #[test]
    fn defaults_map_to_wire_values() {
        let mut config = Config::default();
        config.validate().unwrap();
        let cfg = match esp_sync(&config)[1] {
            Message::SetStripConfig(cfg) => cfg,
            other => panic!("expected strip config, got {other:?}"),
        };
        assert_eq!(cfg.strip_id, 0);
        assert_eq!(cfg.gpio, crate::config::DEFAULT_GPIO);
        assert_eq!(cfg.gamma_x100, 220);
        assert_eq!(cfg.saturation, 100);
        assert_eq!(cfg.reverse_flags, Reverse::default().flags());
        // Default chain: left, top, right, bottom.
        assert_eq!(cfg.chain, [3, 0, 1, 2]);
        assert_eq!(cfg.counts, [0, 0, 0, 0]);
    }

    #[test]
    fn hello_ack_reports_capabilities() {
        let config = Config::default();
        let ack = hello_ack(&config);
        assert_eq!(ack.proto_version, VERSION);
        assert_eq!(ack.display_model, display::NONE);
        assert_eq!(ack.max_strips, 2);
    }

    #[test]
    fn action_wire_ids_match_protocol() {
        assert_eq!(modes::action_wire_id("next_mode"), Some(action::NEXT_MODE));
        assert_eq!(modes::action_wire_id("prev_mode"), Some(action::PREV_MODE));
        assert_eq!(modes::action_wire_id("mode:static"), Some(action::MODE));
        assert_eq!(
            modes::action_wire_id("brightness_up"),
            Some(action::BRIGHTNESS_UP)
        );
        assert_eq!(
            modes::action_wire_id("brightness_down"),
            Some(action::BRIGHTNESS_DOWN)
        );
        assert_eq!(modes::action_wire_id("toggle"), Some(action::TOGGLE));
        assert_eq!(modes::action_wire_id("off"), Some(action::OFF));
        assert_eq!(modes::action_wire_id("bogus"), None);
    }
}
