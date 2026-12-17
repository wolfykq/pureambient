//! Mode state machine (stage E).
//!
//! Single place where user intents — CLI requests and `ButtonEvent`s from the
//! firmware — are applied to the configuration (AGENTS.md §4: the daemon is
//! the single source of truth). Every method mutates the in-memory [`Config`]
//! and returns the protocol messages that must be broadcast; persistence
//! (`config::save`) and sending are the caller's job.
//!
//! Toggle memory (the last non-`off` mode per strip) is runtime-only and not
//! persisted; after a restart, [`ModeEngine::toggle`] from `off` falls back to
//! the first registered mode.
//!
//! The firmware applies fixed button actions locally before reporting them
//! (see `docs/protocol-v2.md`), so adopting the same action here yields the
//! same state on both sides — no cyclic bounce-back is needed.

use std::collections::BTreeMap;

use ambylight_protocol::{action, Message, Rgb8, SetMode, Tlv, TlvList, ALL_STRIPS};
use thiserror::Error;

use crate::config::{Config, StripConfig};
use crate::modes::{self, Mode};

/// Step for `brightness_up`/`brightness_down` button actions (percent).
pub const BRIGHTNESS_STEP: u8 = 10;

/// Colour reused when a `static` mode is applied without an explicit colour
/// and the strip has no stored colour yet.
pub const DEFAULT_STATIC_COLOR: &str = "#ffffff";

/// Failure while applying a mode operation.
#[derive(Debug, Error)]
pub enum StateError {
    /// Mode name not in the registry.
    #[error("unknown mode '{0}'")]
    UnknownMode(String),
    /// No strips matched the target selector.
    #[error("no strips matched")]
    NoStrips,
    /// Brightness outside 0..=100.
    #[error("brightness {0} must be 0..=100")]
    InvalidBrightness(u8),
    /// Colour is not `#rgb` or `#rrggbb`.
    #[error("colour '{0}' must be #rgb or #rrggbb")]
    InvalidColor(String),
    /// Button action id is not one of the fixed actions or `mode`.
    #[error("unknown button action {0:#04x}")]
    UnknownButtonAction(u8),
    /// Button id is not present in the configuration.
    #[error("unknown button {0}")]
    UnknownButton(u8),
}

/// One protocol message produced by the state machine, with its target strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outgoing {
    /// Target strip id (always concrete; the daemon sends one message per
    /// strip instead of relying on [`ALL_STRIPS`]).
    pub strip_id: u8,
    /// Message to send over the link.
    pub message: Message,
}

/// Runtime mode state: owns the toggle memory only; the persisted truth is
/// the [`Config`] passed into every method.
#[derive(Clone, Debug, Default)]
pub struct ModeEngine {
    /// Last non-`off` mode id per strip id (runtime only, not persisted).
    last_active: BTreeMap<u8, u8>,
}

impl ModeEngine {
    /// Empty engine (no toggle memory).
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply an explicit mode to the target strip(s).
    ///
    /// `strip` `None` targets every enabled strip; `Some(id)` targets exactly
    /// that strip (even if disabled). `color` overrides the stored `static`
    /// colour; without it the strip's existing colour (or
    /// [`DEFAULT_STATIC_COLOR`]) is reused.
    pub fn set_mode(
        &mut self,
        config: &mut Config,
        strip: Option<u8>,
        mode_name: &str,
        color: Option<&str>,
    ) -> Result<Vec<Outgoing>, StateError> {
        let mode = modes::mode_by_name(mode_name)
            .ok_or_else(|| StateError::UnknownMode(mode_name.to_string()))?;
        self.set_mode_object(config, strip, mode, color)
    }

    /// Cycle the mode of the target strip(s) forward (`next_mode`) or
    /// backward (`prev_mode`) through the registry order.
    pub fn cycle(
        &mut self,
        config: &mut Config,
        strip: Option<u8>,
        forward: bool,
    ) -> Result<Vec<Outgoing>, StateError> {
        let ids = resolve_ids(config, strip)?;
        let len = modes::MODES.len();
        let mut outgoing = Vec::with_capacity(ids.len());
        for &id in &ids {
            let strip_cfg = strip_mut(config, id).ok_or(StateError::NoStrips)?;
            let current = current_mode_id(strip_cfg);
            let idx = modes::MODES
                .iter()
                .position(|m| m.id == current)
                .unwrap_or(0);
            let next = if forward {
                (idx + 1) % len
            } else {
                (idx + len - 1) % len
            };
            let (mode_id, color, changed) =
                self.apply_mode(strip_cfg, id, modes::MODES[next], None)?;
            if changed {
                outgoing.push(set_mode_outgoing(id, mode_id, color));
            }
        }
        Ok(outgoing)
    }

    /// Toggle between `off` and the last non-`off` mode of each target strip.
    /// Without stored memory (fresh daemon), `toggle` from `off` restores the
    /// first registered mode.
    pub fn toggle(
        &mut self,
        config: &mut Config,
        strip: Option<u8>,
    ) -> Result<Vec<Outgoing>, StateError> {
        let ids = resolve_ids(config, strip)?;
        let off = modes::mode_by_name("off").unwrap_or(modes::MODES[0]);
        let mut outgoing = Vec::with_capacity(ids.len());
        for &id in &ids {
            let strip_cfg = strip_mut(config, id).ok_or(StateError::NoStrips)?;
            let current = current_mode_id(strip_cfg);
            let mode = if current == off.id {
                let restored = self
                    .last_active
                    .get(&id)
                    .copied()
                    .unwrap_or(modes::MODES[0].id);
                modes::mode_by_id(restored).unwrap_or(modes::MODES[0])
            } else {
                self.last_active.insert(id, current);
                off
            };
            let (mode_id, color, changed) = self.apply_mode(strip_cfg, id, mode, None)?;
            if changed {
                outgoing.push(set_mode_outgoing(id, mode_id, color));
            }
        }
        Ok(outgoing)
    }

    /// Force `off` on the target strip(s), remembering the current mode for
    /// [`ModeEngine::toggle`].
    pub fn off(
        &mut self,
        config: &mut Config,
        strip: Option<u8>,
    ) -> Result<Vec<Outgoing>, StateError> {
        let ids = resolve_ids(config, strip)?;
        let off = modes::mode_by_name("off").unwrap_or(modes::MODES[0]);
        let mut outgoing = Vec::with_capacity(ids.len());
        for &id in &ids {
            let strip_cfg = strip_mut(config, id).ok_or(StateError::NoStrips)?;
            let current = current_mode_id(strip_cfg);
            if current != off.id {
                self.last_active.insert(id, current);
            }
            let (mode_id, color, changed) = self.apply_mode(strip_cfg, id, off, None)?;
            if changed {
                outgoing.push(set_mode_outgoing(id, mode_id, color));
            }
        }
        Ok(outgoing)
    }

    /// Set an explicit brightness (percent) on the target strip(s). Strips
    /// already at the value are left untouched (idempotent).
    pub fn set_brightness(
        &mut self,
        config: &mut Config,
        strip: Option<u8>,
        brightness: u8,
    ) -> Result<Vec<Outgoing>, StateError> {
        if brightness > 100 {
            return Err(StateError::InvalidBrightness(brightness));
        }
        let ids = resolve_ids(config, strip)?;
        let mut outgoing = Vec::with_capacity(ids.len());
        for &id in &ids {
            let strip_cfg = strip_mut(config, id).ok_or(StateError::NoStrips)?;
            if strip_cfg.brightness == Some(brightness) {
                continue;
            }
            strip_cfg.brightness = Some(brightness);
            outgoing.push(Outgoing {
                strip_id: id,
                message: Message::SetBrightness {
                    strip_id: id,
                    brightness,
                },
            });
        }
        Ok(outgoing)
    }

    /// Step brightness up/down by [`BRIGHTNESS_STEP`], clamped to 0..=100.
    /// At the clamp the call is a no-op (idempotent).
    pub fn brightness_step(
        &mut self,
        config: &mut Config,
        strip: Option<u8>,
        up: bool,
    ) -> Result<Vec<Outgoing>, StateError> {
        let ids = resolve_ids(config, strip)?;
        let mut outgoing = Vec::with_capacity(ids.len());
        for &id in &ids {
            let strip_cfg = strip_mut(config, id).ok_or(StateError::NoStrips)?;
            let current = strip_cfg.brightness.unwrap_or(100);
            let next = if up {
                current.saturating_add(BRIGHTNESS_STEP).min(100)
            } else {
                current.saturating_sub(BRIGHTNESS_STEP)
            };
            if next == current {
                continue;
            }
            strip_cfg.brightness = Some(next);
            outgoing.push(Outgoing {
                strip_id: id,
                message: Message::SetBrightness {
                    strip_id: id,
                    brightness: next,
                },
            });
        }
        Ok(outgoing)
    }

    /// Apply a `ButtonEvent` received from the firmware.
    ///
    /// Fixed actions are applied exactly as the ESP already applied them
    /// locally. The `mode` action resolves its target from the button
    /// configuration (`mode:<name|id>`); its strip target comes from the
    /// event (echo of the button config, `0xFF` = all strips).
    pub fn button(
        &mut self,
        config: &mut Config,
        event: &ambylight_protocol::ButtonEvent,
    ) -> Result<Vec<Outgoing>, StateError> {
        let strip = if event.strip_id == ALL_STRIPS {
            None
        } else {
            Some(event.strip_id)
        };
        match event.action_id {
            action::NEXT_MODE => self.cycle(config, strip, true),
            action::PREV_MODE => self.cycle(config, strip, false),
            action::BRIGHTNESS_UP => self.brightness_step(config, strip, true),
            action::BRIGHTNESS_DOWN => self.brightness_step(config, strip, false),
            action::TOGGLE => self.toggle(config, strip),
            action::OFF => self.off(config, strip),
            action::MODE => {
                let button = config
                    .buttons
                    .get(event.button_id as usize)
                    .ok_or(StateError::UnknownButton(event.button_id))?;
                let target = modes::action_mode_id(&button.action)
                    .ok_or_else(|| StateError::UnknownMode(button.action.clone()))?;
                let mode = modes::mode_by_id(target)
                    .ok_or_else(|| StateError::UnknownMode(format!("{target:#04x}")))?;
                self.set_mode_object(config, strip, mode, None)
            }
            other => Err(StateError::UnknownButtonAction(other)),
        }
    }

    /// Shared implementation of [`ModeEngine::set_mode`] for an already
    /// resolved [`Mode`].
    fn set_mode_object(
        &mut self,
        config: &mut Config,
        strip: Option<u8>,
        mode: Mode,
        color: Option<&str>,
    ) -> Result<Vec<Outgoing>, StateError> {
        let ids = resolve_ids(config, strip)?;
        let mut outgoing = Vec::with_capacity(ids.len());
        for &id in &ids {
            let strip_cfg = strip_mut(config, id).ok_or(StateError::NoStrips)?;
            let (mode_id, color, changed) = self.apply_mode(strip_cfg, id, mode, color)?;
            if changed {
                outgoing.push(set_mode_outgoing(id, mode_id, color));
            }
        }
        Ok(outgoing)
    }

    /// Mutate one strip's mode, updating toggle memory; returns the mode id
    /// and the colour TLV payload (if `static`).
    fn apply_mode(
        &mut self,
        strip_cfg: &mut StripConfig,
        strip_id: u8,
        mode: Mode,
        color_override: Option<&str>,
    ) -> Result<(u8, Option<Rgb8>, bool), StateError> {
        let before = (strip_cfg.mode.clone(), strip_cfg.mode_params.clone());
        strip_cfg.mode = Some(mode.name.to_string());
        let color = if mode.name == "static" {
            let rgb = match color_override {
                Some(value) => Some(
                    parse_hex_color(value)
                        .ok_or_else(|| StateError::InvalidColor(value.to_string()))?,
                ),
                None => stored_color(strip_cfg).or_else(|| parse_hex_color(DEFAULT_STATIC_COLOR)),
            };
            match rgb {
                Some(rgb) => {
                    strip_cfg.mode_params = Some(BTreeMap::from([(
                        "color".to_string(),
                        format_hex_color(rgb),
                    )]));
                }
                None => strip_cfg.mode_params = None,
            }
            rgb
        } else {
            // Keep any stored colour: cycling back to `static` reuses it.
            None
        };
        let off = modes::mode_by_name("off");
        if off.is_none_or(|m| mode.id != m.id) {
            self.last_active.insert(strip_id, mode.id);
        }
        let changed = before != (strip_cfg.mode.clone(), strip_cfg.mode_params.clone());
        Ok((mode.id, color, changed))
    }
}

/// Resolve the target strip selector into concrete strip ids.
fn resolve_ids(config: &Config, strip: Option<u8>) -> Result<Vec<u8>, StateError> {
    match strip {
        Some(id) => {
            let exists = config
                .strips
                .iter()
                .enumerate()
                .any(|(idx, s)| strip_id(s, idx) == id);
            if exists {
                Ok(vec![id])
            } else {
                Err(StateError::NoStrips)
            }
        }
        None => {
            let ids: Vec<u8> = config
                .strips
                .iter()
                .enumerate()
                .filter(|(_, s)| s.enabled.unwrap_or(true))
                .map(|(idx, s)| strip_id(s, idx))
                .collect();
            if ids.is_empty() {
                Err(StateError::NoStrips)
            } else {
                Ok(ids)
            }
        }
    }
}

fn strip_id(strip: &StripConfig, idx: usize) -> u8 {
    strip.id.unwrap_or(idx as u8)
}

fn strip_mut(config: &mut Config, id: u8) -> Option<&mut StripConfig> {
    config
        .strips
        .iter_mut()
        .enumerate()
        .find_map(|(idx, s)| (strip_id(s, idx) == id).then_some(s))
}

fn current_mode_id(strip: &StripConfig) -> u8 {
    strip
        .mode
        .as_deref()
        .and_then(modes::mode_by_name)
        .map(|m| m.id)
        .unwrap_or(modes::MODES[0].id)
}

fn stored_color(strip: &StripConfig) -> Option<Rgb8> {
    strip
        .mode_params
        .as_ref()?
        .get("color")
        .and_then(|value| parse_hex_color(value))
}

fn set_mode_outgoing(strip_id: u8, mode_id: u8, color: Option<Rgb8>) -> Outgoing {
    let mut params = TlvList::default();
    if let Some(rgb) = color {
        // Empty list, 3-byte value: `push` cannot fail here.
        let _ = params.push(Tlv::color(rgb));
    }
    Outgoing {
        strip_id,
        message: Message::SetMode(SetMode {
            strip_id,
            mode_id,
            params,
        }),
    }
}

/// Parse `#rgb` or `#rrggbb` into an [`Rgb8`]; `None` for anything else.
pub fn parse_hex_color(value: &str) -> Option<Rgb8> {
    let hex = value.strip_prefix('#').unwrap_or(value);
    let digit = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    match hex.as_bytes() {
        [a, b, c] => Some(Rgb8::new(digit(*a)? * 17, digit(*b)? * 17, digit(*c)? * 17)),
        [a, b, c, d, e, f] => Some(Rgb8::new(
            digit(*a)? * 16 + digit(*b)?,
            digit(*c)? * 16 + digit(*d)?,
            digit(*e)? * 16 + digit(*f)?,
        )),
        _ => None,
    }
}

/// Canonical `#rrggbb` rendering of a colour (for storage in config).
pub fn format_hex_color(rgb: Rgb8) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb.r, rgb.g, rgb.b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ButtonConfig, Config, StripConfig};
    use ambylight_protocol::ButtonEvent;

    fn config_with_strips(count: usize) -> Config {
        let mut config = Config::default();
        for idx in 0..count {
            // Distinct GPIOs: validate() rejects duplicates.
            config.strips.push(StripConfig {
                gpio: Some(4 + idx as u8),
                ..StripConfig::default()
            });
        }
        config.validate().unwrap();
        config
    }

    fn mode_name(id: u8) -> &'static str {
        modes::mode_by_id(id).unwrap().name
    }

    #[test]
    fn set_mode_updates_all_enabled_strips() {
        let mut config = config_with_strips(2);
        config.strips[1].enabled = Some(false);
        let mut engine = ModeEngine::new();
        let outgoing = engine
            .set_mode(&mut config, None, "static", Some("#ff8800"))
            .unwrap();
        assert_eq!(config.strips[0].mode.as_deref(), Some("static"));
        assert_eq!(
            config.strips[0]
                .mode_params
                .as_ref()
                .unwrap()
                .get("color")
                .unwrap(),
            "#ff8800"
        );
        // Disabled strips are skipped.
        assert_eq!(config.strips[1].mode.as_deref(), Some("ambilight"));
        assert_eq!(outgoing.len(), 1);
        assert_eq!(outgoing[0].strip_id, 0);
    }

    #[test]
    fn set_mode_explicit_disabled_strip_still_applies() {
        let mut config = config_with_strips(1);
        config.strips[0].enabled = Some(false);
        let mut engine = ModeEngine::new();
        let outgoing = engine.set_mode(&mut config, Some(0), "off", None).unwrap();
        assert_eq!(outgoing.len(), 1);
        assert_eq!(config.strips[0].mode.as_deref(), Some("off"));
    }

    #[test]
    fn set_mode_unknown_strip_errors() {
        let mut config = config_with_strips(1);
        let mut engine = ModeEngine::new();
        assert!(engine.set_mode(&mut config, Some(7), "off", None).is_err());
    }

    #[test]
    fn set_mode_unknown_mode_errors() {
        let mut config = config_with_strips(1);
        let mut engine = ModeEngine::new();
        assert!(matches!(
            engine.set_mode(&mut config, None, "bogus", None),
            Err(StateError::UnknownMode(_))
        ));
    }

    #[test]
    fn set_mode_idempotent_when_unchanged() {
        let mut config = config_with_strips(1);
        let mut engine = ModeEngine::new();
        // Default mode is already ambilight: no change, no message.
        assert!(engine
            .set_mode(&mut config, None, "ambilight", None)
            .unwrap()
            .is_empty());
        assert_eq!(
            engine
                .set_mode(&mut config, None, "off", None)
                .unwrap()
                .len(),
            1
        );
        // Applying the same mode again: no change, no message.
        assert!(engine
            .set_mode(&mut config, None, "off", None)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn static_reuses_stored_color() {
        let mut config = config_with_strips(1);
        let mut engine = ModeEngine::new();
        engine
            .set_mode(&mut config, None, "static", Some("#ff0000"))
            .unwrap();
        // Cycle away and back: stored colour must survive without --color.
        engine.cycle(&mut config, None, true).unwrap(); // static -> off
        let outgoing = engine.set_mode(&mut config, None, "static", None).unwrap();
        assert_eq!(
            config.strips[0]
                .mode_params
                .as_ref()
                .unwrap()
                .get("color")
                .unwrap(),
            "#ff0000"
        );
        let Message::SetMode(msg) = outgoing[0].message else {
            panic!("expected SetMode");
        };
        assert_eq!(msg.params.as_slice()[0].value_slice().len(), 3);
        assert_eq!(msg.params.as_slice()[0].value_slice(), &[0xff, 0x00, 0x00]);
    }

    #[test]
    fn static_falls_back_to_default_color() {
        let mut config = config_with_strips(1);
        let mut engine = ModeEngine::new();
        // Cycle into static with no stored colour: default white.
        engine.cycle(&mut config, None, true).unwrap(); // ambilight -> static
        assert_eq!(
            config.strips[0]
                .mode_params
                .as_ref()
                .unwrap()
                .get("color")
                .unwrap(),
            DEFAULT_STATIC_COLOR
        );
    }

    #[test]
    fn cycle_wraps_forward_and_back() {
        let mut config = config_with_strips(1);
        let mut engine = ModeEngine::new();
        let names = |c: &Config| mode_name(current_mode_id(&c.strips[0]));
        assert_eq!(names(&config), "ambilight");
        engine.cycle(&mut config, None, true).unwrap();
        assert_eq!(names(&config), "static");
        engine.cycle(&mut config, None, true).unwrap();
        assert_eq!(names(&config), "off");
        engine.cycle(&mut config, None, true).unwrap();
        assert_eq!(names(&config), "ambilight");
        engine.cycle(&mut config, None, false).unwrap();
        assert_eq!(names(&config), "off");
    }

    #[test]
    fn toggle_remembers_last_active_mode() {
        let mut config = config_with_strips(1);
        let mut engine = ModeEngine::new();
        engine
            .set_mode(&mut config, None, "static", Some("#123456"))
            .unwrap();
        engine.toggle(&mut config, None).unwrap();
        assert_eq!(mode_name(current_mode_id(&config.strips[0])), "off");
        let outgoing = engine.toggle(&mut config, None).unwrap();
        assert_eq!(
            config.strips[0]
                .mode_params
                .as_ref()
                .unwrap()
                .get("color")
                .unwrap(),
            "#123456"
        );
        let Message::SetMode(msg) = outgoing[0].message else {
            panic!("expected SetMode");
        };
        assert_eq!(msg.mode_id, 2);
    }

    #[test]
    fn toggle_fresh_engine_defaults_to_first_mode() {
        let mut config = config_with_strips(1);
        config.strips[0].mode = Some("off".to_string());
        let mut engine = ModeEngine::new();
        engine.toggle(&mut config, None).unwrap();
        assert_eq!(mode_name(current_mode_id(&config.strips[0])), "ambilight");
    }

    #[test]
    fn off_remembers_previous_mode() {
        let mut config = config_with_strips(1);
        let mut engine = ModeEngine::new();
        engine
            .set_mode(&mut config, None, "static", Some("#abcdef"))
            .unwrap();
        engine.off(&mut config, None).unwrap();
        engine.toggle(&mut config, None).unwrap();
        assert_eq!(
            config.strips[0]
                .mode_params
                .as_ref()
                .unwrap()
                .get("color")
                .unwrap(),
            "#abcdef"
        );
    }

    #[test]
    fn brightness_steps_clamp() {
        let mut config = config_with_strips(1);
        config.strips[0].brightness = Some(95);
        let mut engine = ModeEngine::new();
        let outgoing = engine.brightness_step(&mut config, None, true).unwrap();
        assert_eq!(config.strips[0].brightness, Some(100));
        assert_eq!(
            outgoing[0].message,
            Message::SetBrightness {
                strip_id: 0,
                brightness: 100
            }
        );
        // At the clamp: idempotent no-op.
        let outgoing = engine.brightness_step(&mut config, None, true).unwrap();
        assert!(outgoing.is_empty());
        // Back down to 0.
        for _ in 0..12 {
            engine.brightness_step(&mut config, None, false).unwrap();
        }
        assert_eq!(config.strips[0].brightness, Some(0));
        let outgoing = engine.brightness_step(&mut config, None, false).unwrap();
        assert!(outgoing.is_empty());
    }

    #[test]
    fn set_brightness_validates_range() {
        let mut config = config_with_strips(1);
        let mut engine = ModeEngine::new();
        assert!(matches!(
            engine.set_brightness(&mut config, None, 101),
            Err(StateError::InvalidBrightness(101))
        ));
        engine.set_brightness(&mut config, Some(0), 50).unwrap();
        assert_eq!(config.strips[0].brightness, Some(50));
    }

    #[test]
    fn button_next_mode_matches_cli_cycle() {
        let mut config_a = config_with_strips(1);
        let mut engine_a = ModeEngine::new();
        engine_a.cycle(&mut config_a, None, true).unwrap();

        let mut config_b = config_with_strips(1);
        let mut engine_b = ModeEngine::new();
        engine_b
            .button(
                &mut config_b,
                &ButtonEvent {
                    button_id: 0,
                    action_id: action::NEXT_MODE,
                    strip_id: ALL_STRIPS,
                },
            )
            .unwrap();

        assert_eq!(config_a, config_b);
    }

    #[test]
    fn button_mode_resolves_from_button_config() {
        let mut config = config_with_strips(1);
        config.buttons.push(ButtonConfig {
            gpio: 5,
            action: "mode:static".to_string(),
            debounce_ms: 30,
            strip: None,
        });
        let mut engine = ModeEngine::new();
        engine
            .button(
                &mut config,
                &ButtonEvent {
                    button_id: 0,
                    action_id: action::MODE,
                    strip_id: 0,
                },
            )
            .unwrap();
        assert_eq!(config.strips[0].mode.as_deref(), Some("static"));
        assert_eq!(
            config.strips[0]
                .mode_params
                .as_ref()
                .unwrap()
                .get("color")
                .unwrap(),
            DEFAULT_STATIC_COLOR
        );
    }

    #[test]
    fn button_unknown_id_errors() {
        let mut config = config_with_strips(1);
        let mut engine = ModeEngine::new();
        assert!(matches!(
            engine.button(
                &mut config,
                &ButtonEvent {
                    button_id: 9,
                    action_id: action::MODE,
                    strip_id: ALL_STRIPS,
                },
            ),
            Err(StateError::UnknownButton(9))
        ));
    }

    #[test]
    fn button_unknown_action_errors() {
        let mut config = config_with_strips(1);
        let mut engine = ModeEngine::new();
        assert!(matches!(
            engine.button(
                &mut config,
                &ButtonEvent {
                    button_id: 0,
                    action_id: 0x7f,
                    strip_id: ALL_STRIPS,
                },
            ),
            Err(StateError::UnknownButtonAction(0x7f))
        ));
    }

    #[test]
    fn parse_hex_colors() {
        assert_eq!(parse_hex_color("#f80"), Some(Rgb8::new(255, 136, 0)));
        assert_eq!(parse_hex_color("ff8800"), Some(Rgb8::new(255, 136, 0)));
        assert_eq!(parse_hex_color("#fff"), Some(Rgb8::new(255, 255, 255)));
        assert_eq!(parse_hex_color("#ff88"), None);
        assert_eq!(parse_hex_color("#gg0000"), None);
        assert_eq!(parse_hex_color(""), None);
        assert_eq!(format_hex_color(Rgb8::new(15, 136, 0)), "#0f8800");
    }

    #[test]
    fn non_static_modes_keep_stored_color() {
        let mut config = config_with_strips(1);
        let mut engine = ModeEngine::new();
        engine
            .set_mode(&mut config, None, "static", Some("#ff0000"))
            .unwrap();
        engine.set_mode(&mut config, None, "off", None).unwrap();
        // The colour survives for the next `static` application.
        assert_eq!(
            config.strips[0]
                .mode_params
                .as_ref()
                .unwrap()
                .get("color")
                .unwrap(),
            "#ff0000"
        );
    }
}
