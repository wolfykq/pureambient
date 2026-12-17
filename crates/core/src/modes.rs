//! Mode and button-action registry.
//!
//! The registry is extensible: new modes are added to `MODES` without changes
//! to the protocol (TLV parameters) or the daemon state machine.

use crate::config::ConfigError;

/// A registered strip mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mode {
    /// Wire `mode_id` (protocol `SetMode`).
    pub id: u8,
    /// Config/CLI name.
    pub name: &'static str,
}

/// Known modes, ordered by `mode_id`. `0x80..` is reserved for
/// vendor/extensions.
pub const MODES: [Mode; 3] = [
    Mode {
        id: 1,
        name: "ambilight",
    },
    Mode {
        id: 2,
        name: "static",
    },
    Mode { id: 3, name: "off" },
];

/// Look a mode up by config/CLI name.
pub fn mode_by_name(name: &str) -> Option<Mode> {
    MODES.iter().copied().find(|m| m.name == name)
}

/// Look a mode up by wire id.
pub fn mode_by_id(id: u8) -> Option<Mode> {
    MODES.iter().copied().find(|m| m.id == id)
}

/// Fixed button actions (plus `mode:<name|id>`).
const FIXED_ACTIONS: [&str; 6] = [
    "next_mode",
    "prev_mode",
    "brightness_up",
    "brightness_down",
    "toggle",
    "off",
];

/// Whether a button action string is supported (incl. `mode:<mode>`).
pub fn action_is_known(action: &str) -> bool {
    if FIXED_ACTIONS.contains(&action) {
        return true;
    }
    match action.strip_prefix("mode:") {
        Some(target) => {
            mode_by_name(target).is_some()
                || target.parse::<u8>().ok().and_then(mode_by_id).is_some()
        }
        None => false,
    }
}

/// Parse `mode:<target>` into a mode id; `None` for fixed actions and unknown targets.
pub fn action_mode_id(action: &str) -> Option<u8> {
    let target = action.strip_prefix("mode:")?;
    if let Some(mode) = mode_by_name(target) {
        return Some(mode.id);
    }
    target.parse::<u8>().ok().and_then(mode_by_id).map(|m| m.id)
}

/// Map a config action string to its wire action id (protocol `action`
/// module); `None` for unknown actions.
pub fn action_wire_id(action: &str) -> Option<u8> {
    if action.starts_with("mode:") {
        return Some(ambylight_protocol::action::MODE);
    }
    match action {
        "next_mode" => Some(ambylight_protocol::action::NEXT_MODE),
        "prev_mode" => Some(ambylight_protocol::action::PREV_MODE),
        "brightness_up" => Some(ambylight_protocol::action::BRIGHTNESS_UP),
        "brightness_down" => Some(ambylight_protocol::action::BRIGHTNESS_DOWN),
        "toggle" => Some(ambylight_protocol::action::TOGGLE),
        "off" => Some(ambylight_protocol::action::OFF),
        _ => None,
    }
}

/// Validate that a config declares a known mode; returns the mode id.
pub fn mode_id_or_err(strip_index: usize, name: &str) -> Result<u8, ConfigError> {
    mode_by_name(name).map(|m| m.id).ok_or_else(|| {
        ConfigError::new(format!(
            "strips[{strip_index}]: unknown mode '{name}' (known: {})",
            MODES.iter().map(|m| m.name).collect::<Vec<_>>().join(", ")
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_lookup_both_ways() {
        assert_eq!(mode_by_name("static").unwrap().id, 2);
        assert_eq!(mode_by_id(3).unwrap().name, "off");
        assert!(mode_by_name("nope").is_none());
        assert!(mode_by_id(99).is_none());
    }

    #[test]
    fn known_actions() {
        assert!(action_is_known("next_mode"));
        assert!(action_is_known("off"));
        assert!(action_is_known("mode:static"));
        assert!(action_is_known("mode:2"));
        assert!(!action_is_known("mode:bogus"));
        assert!(!action_is_known("explode"));
    }

    #[test]
    fn parses_mode_target() {
        assert_eq!(action_mode_id("mode:static"), Some(2));
        assert_eq!(action_mode_id("next_mode"), None);
    }
}
