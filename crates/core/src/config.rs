//! Configuration model (TOML), defaults and validation.
//!
//! Schema and defaults are documented in `docs/config.md`; the `v1 → v2`
//! migration lives here too (`migrate_v1_to_v2`).

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// One of the four strip sides, wire index: `0 = top, 1 = right, 2 = bottom, 3 = left`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Top,
    Right,
    Bottom,
    #[default]
    Left,
}

impl Side {
    /// Wire index of the side.
    pub const fn index(self) -> u8 {
        match self {
            Side::Top => 0,
            Side::Right => 1,
            Side::Bottom => 2,
            Side::Left => 3,
        }
    }

    /// Decode a wire index; `4..=255` are invalid.
    pub const fn from_index(value: u8) -> Option<Self> {
        match value {
            0 => Some(Side::Top),
            1 => Some(Side::Right),
            2 => Some(Side::Bottom),
            3 => Some(Side::Left),
            _ => None,
        }
    }

    /// All four sides in wire order.
    pub const ALL: [Side; 4] = [Side::Top, Side::Right, Side::Bottom, Side::Left];
}

/// LED count per side. `0` means the side is skipped.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Leds {
    #[serde(default)]
    pub top: u8,
    #[serde(default)]
    pub right: u8,
    #[serde(default)]
    pub bottom: u8,
    #[serde(default)]
    pub left: u8,
}

impl Leds {
    /// Count for one side.
    pub const fn get(&self, side: Side) -> u8 {
        match side {
            Side::Top => self.top,
            Side::Right => self.right,
            Side::Bottom => self.bottom,
            Side::Left => self.left,
        }
    }

    /// Set the count for one side.
    pub fn set(&mut self, side: Side, value: u8) {
        match side {
            Side::Top => self.top = value,
            Side::Right => self.right = value,
            Side::Bottom => self.bottom = value,
            Side::Left => self.left = value,
        }
    }

    /// Total LED count across all sides.
    pub const fn total(&self) -> u16 {
        self.top as u16 + self.right as u16 + self.bottom as u16 + self.left as u16
    }

    /// Wire-order array `[top, right, bottom, left]`.
    pub const fn as_array(&self) -> [u8; 4] {
        [self.top, self.right, self.bottom, self.left]
    }

    /// Build from a wire-order array.
    pub const fn from_array(counts: [u8; 4]) -> Self {
        Self {
            top: counts[0],
            right: counts[1],
            bottom: counts[2],
            left: counts[3],
        }
    }
}

/// Per-side traversal direction.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Reverse {
    #[serde(default)]
    pub top: bool,
    #[serde(default)]
    pub right: bool,
    #[serde(default)]
    pub bottom: bool,
    #[serde(default)]
    pub left: bool,
}

impl Reverse {
    /// Direction flag for one side.
    pub const fn get(&self, side: Side) -> bool {
        match side {
            Side::Top => self.top,
            Side::Right => self.right,
            Side::Bottom => self.bottom,
            Side::Left => self.left,
        }
    }

    /// Set the direction flag for one side.
    pub fn set(&mut self, side: Side, value: bool) {
        match side {
            Side::Top => self.top = value,
            Side::Right => self.right = value,
            Side::Bottom => self.bottom = value,
            Side::Left => self.left = value,
        }
    }

    /// Wire flags byte: bit 0 top, 1 right, 2 bottom, 3 left.
    pub const fn flags(&self) -> u8 {
        (self.top as u8)
            | ((self.right as u8) << 1)
            | ((self.bottom as u8) << 2)
            | ((self.left as u8) << 3)
    }

    /// Decode from a wire flags byte.
    pub const fn from_flags(flags: u8) -> Self {
        Self {
            top: flags & 0x01 != 0,
            right: flags & 0x02 != 0,
            bottom: flags & 0x04 != 0,
            left: flags & 0x08 != 0,
        }
    }
}

/// One configured strip. `Option` fields fall back to defaults in `validate`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StripConfig {
    #[serde(default)]
    pub id: Option<u8>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub gpio: Option<u8>,
    #[serde(default)]
    pub monitor: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub brightness: Option<u8>,
    #[serde(default)]
    pub gamma: Option<f32>,
    #[serde(default)]
    pub saturation: Option<u8>,
    #[serde(default)]
    pub chain: Option<Vec<Side>>,
    #[serde(default)]
    pub leds: Option<Leds>,
    #[serde(default)]
    pub reverse: Option<Reverse>,
    #[serde(default)]
    pub mode_params: Option<BTreeMap<String, String>>,
}

/// `[daemon]` section.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DaemonConfig {
    #[serde(default = "default_fps")]
    pub fps: u8,
    #[serde(default = "default_log_level")]
    pub log_level: String,
    /// Serial port of the ESP32 bridge (e.g. `/dev/ttyACM0`). `None` enables
    /// auto-detection of the board's USB serial port.
    #[serde(default)]
    pub port: Option<String>,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            fps: default_fps(),
            log_level: default_log_level(),
            port: None,
        }
    }
}

fn default_fps() -> u8 {
    30
}

fn default_log_level() -> String {
    "info".to_string()
}

/// `[display]` section.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DisplayConfig {
    #[serde(default = "default_display_model")]
    pub model: String,
    #[serde(default)]
    pub width: Option<u16>,
    #[serde(default)]
    pub height: Option<u16>,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            model: default_display_model(),
            width: None,
            height: None,
        }
    }
}

fn default_display_model() -> String {
    "none".to_string()
}

/// One `[[buttons]]` entry.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ButtonConfig {
    pub gpio: u8,
    pub action: String,
    #[serde(default = "default_debounce_ms")]
    pub debounce_ms: u16,
    /// Target strip; `None` means all strips.
    #[serde(default)]
    pub strip: Option<u8>,
}

fn default_debounce_ms() -> u16 {
    30
}

/// Full configuration. Missing sections/fields fall back to defaults.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub daemon: DaemonConfig,
    #[serde(default)]
    pub strips: Vec<StripConfig>,
    #[serde(default)]
    pub display: DisplayConfig,
    #[serde(default)]
    pub buttons: Vec<ButtonConfig>,
}

/// Validation failure with a human-readable location.
#[derive(Debug, Error)]
pub struct ConfigError {
    pub message: String,
}

impl ConfigError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Default GPIO for a strip on the ESP32-C6 SuperMini board profile.
pub const DEFAULT_GPIO: u8 = 4;
/// Maximum strips on one ESP32-C6 (two RMT TX channels).
pub const MAX_STRIPS: usize = 2;
/// Maximum zones per side (protocol limit).
pub const MAX_ZONES_PER_SIDE: u8 = 64;
/// Maximum total LED count (protocol limit).
pub const MAX_TOTAL_LEDS: u16 = 192;
/// Supported display models.
pub const DISPLAY_MODELS: [&str; 2] = ["none", "st7789"];
/// Supported st7789 resolutions.
pub const ST7789_RES: [(u16, u16); 2] = [(170, 320), (240, 320)];

/// Parse a TOML document into a validated config (v1 input is migrated first).
pub fn parse(text: &str) -> Result<Config, ConfigError> {
    let text = migrate_v1_to_v2(text)?;
    let mut config: Config =
        toml::from_str(&text).map_err(|e| ConfigError::new(format!("invalid TOML: {e}")))?;
    config.validate()?;
    Ok(config)
}

impl Config {
    /// Fill defaults and check all constraints from `docs/config.md` §5.
    pub fn validate(&mut self) -> Result<(), ConfigError> {
        validate(self)
    }
}

/// Load a config file; a missing file yields defaults. A v1 file is migrated
/// on the fly: the original is kept as `<name>.bak`, the file is rewritten in
/// v2 format (atomic).
pub fn load(path: &Path) -> Result<Config, ConfigError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(err) => {
            return Err(ConfigError::new(format!(
                "cannot read {}: {err}",
                path.display()
            )))
        }
    };
    let migrated = migrate_v1_to_v2(&text)?;
    if migrated != text {
        let backup = path.with_extension("toml.bak");
        std::fs::write(&backup, &text).map_err(|e| {
            ConfigError::new(format!("cannot write backup {}: {e}", backup.display()))
        })?;
        save(path, &parse(&migrated)?)?;
    }
    parse(&migrated)
}

/// Write the config atomically: validate, serialize to a temp file next to
/// the target, then rename over it.
pub fn save(path: &Path, config: &Config) -> Result<(), ConfigError> {
    let mut checked = config.clone();
    checked.validate()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| ConfigError::new(format!("cannot create {}: {e}", parent.display())))?;
    }
    let text = toml::to_string_pretty(&checked)
        .map_err(|e| ConfigError::new(format!("failed to serialize config: {e}")))?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text)
        .map_err(|e| ConfigError::new(format!("cannot write {}: {e}", tmp.display())))?;
    std::fs::rename(&tmp, path)
        .map_err(|e| ConfigError::new(format!("cannot rename {}: {e}", path.display())))?;
    Ok(())
}

/// Validate in place: fill defaults, then check every constraint from
/// `docs/config.md` §5.
pub fn validate(config: &mut Config) -> Result<(), ConfigError> {
    // Defaults.
    if config.strips.is_empty() {
        config.strips.push(StripConfig::default());
    }
    for strip in &mut config.strips {
        strip.enabled.get_or_insert(true);
        strip.gpio.get_or_insert(DEFAULT_GPIO);
        strip.mode.get_or_insert_with(|| "ambilight".to_string());
        strip.brightness.get_or_insert(100);
        strip.gamma.get_or_insert(2.2);
        strip.saturation.get_or_insert(100);
        strip.leds.get_or_insert(Leds::default());
        strip.reverse.get_or_insert(Reverse::default());
        strip
            .chain
            .get_or_insert_with(|| vec![Side::Left, Side::Top, Side::Right, Side::Bottom]);
    }
    if config.display.width.is_none() && config.display.model == "st7789" {
        config.display.width = Some(170);
        config.display.height.get_or_insert(320);
    }

    // Daemon.
    if !(1..=60).contains(&config.daemon.fps) {
        return Err(ConfigError::new("daemon.fps must be 1..=60"));
    }
    if !matches!(
        config.daemon.log_level.as_str(),
        "trace" | "debug" | "info" | "warn" | "error"
    ) {
        return Err(ConfigError::new(
            "daemon.log_level must be trace|debug|info|warn|error",
        ));
    }
    if let Some(port) = &config.daemon.port {
        if port.trim().is_empty() {
            return Err(ConfigError::new("daemon.port must not be empty"));
        }
    }

    // Strips: unique ids, gpio, chain permutation, ranges.
    if config.strips.len() > MAX_STRIPS {
        return Err(ConfigError::new(format!(
            "too many strips: {} (max {MAX_STRIPS} on ESP32-C6)",
            config.strips.len()
        )));
    }
    let mut used_gpios: Vec<u8> = Vec::new();
    let mut used_ids: Vec<u8> = Vec::new();
    for (idx, strip) in config.strips.iter().enumerate() {
        let id = strip.id.unwrap_or(idx as u8);
        if used_ids.contains(&id) {
            return Err(ConfigError::new(format!(
                "strips[{idx}]: duplicate id {id}"
            )));
        }
        used_ids.push(id);

        let gpio = strip.gpio.unwrap_or(DEFAULT_GPIO);
        if used_gpios.contains(&gpio) {
            return Err(ConfigError::new(format!(
                "strips[{idx}]: gpio {gpio} already in use"
            )));
        }
        used_gpios.push(gpio);

        let chain = strip.chain.as_ref().unwrap();
        if chain.len() != 4 || !is_permutation(chain) {
            return Err(ConfigError::new(format!(
                "strips[{idx}]: chain must be a permutation of all four sides without repeats"
            )));
        }

        let brightness = strip.brightness.unwrap_or(100);
        if brightness > 100 {
            return Err(ConfigError::new(format!(
                "strips[{idx}]: brightness must be 0..=100"
            )));
        }
        let gamma = strip.gamma.unwrap_or(2.2);
        if !(0.5..=5.0).contains(&gamma) {
            return Err(ConfigError::new(format!(
                "strips[{idx}]: gamma must be 0.5..=5.0"
            )));
        }
        let saturation = strip.saturation.unwrap_or(100);
        if saturation > 200 {
            return Err(ConfigError::new(format!(
                "strips[{idx}]: saturation must be 0..=200"
            )));
        }

        let mode = strip.mode.as_deref().unwrap_or("ambilight");
        crate::modes::mode_id_or_err(idx, mode)?;

        let leds = strip.leds.as_ref().unwrap();
        for side in Side::ALL {
            if leds.get(side) > MAX_ZONES_PER_SIDE {
                return Err(ConfigError::new(format!(
                    "strips[{idx}]: leds.{side:?} must be 0..={MAX_ZONES_PER_SIDE}"
                )));
            }
        }
        if leds.total() > MAX_TOTAL_LEDS {
            return Err(ConfigError::new(format!(
                "strips[{idx}]: total LEDs {} exceed limit {MAX_TOTAL_LEDS}",
                leds.total()
            )));
        }
    }

    // Display.
    if !DISPLAY_MODELS.contains(&config.display.model.as_str()) {
        return Err(ConfigError::new(format!(
            "display.model must be one of {DISPLAY_MODELS:?}, got '{}'",
            config.display.model
        )));
    }
    if config.display.model == "st7789" {
        let w = config.display.width.unwrap_or(170);
        let h = config.display.height.unwrap_or(320);
        if !ST7789_RES.contains(&(w, h)) {
            return Err(ConfigError::new(format!(
                "display {}x{} is not supported by st7789 (use 170x320 or 240x320)",
                w, h
            )));
        }
    }

    // Buttons: gpio must not collide with strips, action must be known.
    let button_gpios: Vec<u8> = config.buttons.iter().map(|b| b.gpio).collect();
    for gpio in &used_gpios {
        if button_gpios.contains(gpio) {
            return Err(ConfigError::new(format!(
                "button gpio {gpio} collides with a strip gpio"
            )));
        }
    }
    for (idx, button) in config.buttons.iter().enumerate() {
        if !(20..=50).contains(&button.debounce_ms) {
            return Err(ConfigError::new(format!(
                "buttons[{idx}]: debounce_ms must be 20..=50"
            )));
        }
        if !crate::modes::action_is_known(&button.action) {
            return Err(ConfigError::new(format!(
                "buttons[{idx}]: unknown action '{}'",
                button.action
            )));
        }
        if let Some(strip_id) = button.strip {
            let exists = config
                .strips
                .iter()
                .enumerate()
                .any(|(i, s)| s.id.unwrap_or(i as u8) == strip_id);
            if !exists {
                return Err(ConfigError::new(format!(
                    "buttons[{idx}]: strip {strip_id} does not exist"
                )));
            }
        }
    }

    Ok(())
}

fn is_permutation(chain: &[Side]) -> bool {
    let mut seen = [false; 4];
    for side in chain {
        let idx = side.index() as usize;
        if seen[idx] {
            return false;
        }
        seen[idx] = true;
    }
    seen.iter().all(|s| *s)
}

/// Migrate a v1 config document to v2. Returns the text unchanged when it is
/// already v2 (no `[strip]` section).
pub fn migrate_v1_to_v2(text: &str) -> Result<String, ConfigError> {
    let value: toml::Value =
        toml::from_str(text).map_err(|e| ConfigError::new(format!("invalid TOML: {e}")))?;
    let Some(table) = value.as_table() else {
        return Err(ConfigError::new("config root must be a table"));
    };
    if !table.contains_key("strip") {
        // Already v2 (or an unrelated document): pass through.
        return Ok(text.to_string());
    }
    if table.contains_key("strips") {
        return Err(ConfigError::new(
            "config mixes v1 [strip] and v2 [[strips]] sections",
        ));
    }

    #[derive(Deserialize)]
    struct V1Strip {
        #[serde(default)]
        gpio: Option<u8>,
        #[serde(default)]
        leds: Option<Leds>,
        #[serde(default)]
        reverse: Option<Reverse>,
        #[serde(default)]
        serpentine: Option<bool>,
    }
    #[derive(Deserialize)]
    struct V1 {
        strip: V1Strip,
    }

    let v1: V1 =
        toml::from_str(text).map_err(|e| ConfigError::new(format!("invalid v1 config: {e}")))?;

    let serpentine = v1.strip.serpentine.unwrap_or(false);
    // Serpentine = alternate direction between sides: express as chain +
    // reverse flags (top/bottom reversed), per docs/config.md §6.4. Explicit
    // v1 reverse flags of a serpentine strip are overridden (documented).
    let chain = vec![Side::Left, Side::Top, Side::Right, Side::Bottom];
    let reverse = if serpentine {
        Reverse {
            top: true,
            right: false,
            bottom: true,
            left: false,
        }
    } else {
        v1.strip.reverse.unwrap_or_default()
    };

    let strip = StripConfig {
        id: Some(0),
        name: Some("strip0".to_string()),
        enabled: Some(true),
        gpio: Some(v1.strip.gpio.unwrap_or(DEFAULT_GPIO)),
        monitor: None,
        mode: Some("ambilight".to_string()),
        brightness: Some(100),
        gamma: Some(2.2),
        saturation: Some(100),
        chain: Some(chain),
        leds: Some(v1.strip.leds.unwrap_or_default()),
        reverse: Some(reverse),
        mode_params: None,
    };

    let config = Config {
        daemon: DaemonConfig::default(),
        strips: vec![strip],
        display: DisplayConfig::default(),
        buttons: vec![],
    };
    toml::to_string_pretty(&config)
        .map_err(|e| ConfigError::new(format!("failed to serialize migrated config: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_config_gets_defaults() {
        let mut config = Config::default();
        validate(&mut config).unwrap();
        assert_eq!(config.strips.len(), 1);
        let strip = &config.strips[0];
        assert_eq!(strip.enabled, Some(true));
        assert_eq!(strip.gpio, Some(DEFAULT_GPIO));
        assert_eq!(strip.mode.as_deref(), Some("ambilight"));
        assert_eq!(strip.brightness, Some(100));
        assert_eq!(strip.gamma, Some(2.2));
        assert_eq!(strip.saturation, Some(100));
        assert_eq!(
            strip.chain.as_deref(),
            Some([Side::Left, Side::Top, Side::Right, Side::Bottom].as_slice())
        );
        assert_eq!(strip.leds, Some(Leds::default()));
        assert_eq!(config.display.model, "none");
        assert!(config.buttons.is_empty());
    }

    #[test]
    fn parse_example_from_task() {
        let text = r##"
[daemon]
fps = 30
log_level = "info"

[[strips]]
id = 0
name = "left"
enabled = true
gpio = 4
monitor = "DP-1"
mode = "ambilight"
brightness = 80
gamma = 2.2
saturation = 100
chain = ["left", "top", "right", "bottom"]

[strips.leds]
top = 32
right = 18
bottom = 32
left = 0

[strips.reverse]
top = false
right = false
bottom = false
left = false

[[strips]]
id = 1
name = "right"
enabled = true
gpio = 5
monitor = "HDMI-1"
mode = "static"
brightness = 50
chain = ["top", "right", "bottom", "left"]

[strips.leds]
top = 20
right = 10
bottom = 20
left = 10

[strips.reverse]
top = true
right = false
bottom = true
left = false

[strips.mode_params]
color = "#ff8800"

[display]
model = "none"
width = 170
height = 320

[[buttons]]
gpio = 9
action = "next_mode"
debounce_ms = 30
"##;
        let config = parse(text).unwrap();
        assert_eq!(config.strips.len(), 2);
        assert_eq!(config.strips[0].leds.as_ref().unwrap().left, 0);
        assert_eq!(
            config.strips[1].mode_params.as_ref().unwrap()["color"],
            "#ff8800"
        );
        assert_eq!(config.buttons[0].gpio, 9);
    }

    #[test]
    fn reject_out_of_range_brightness() {
        let mut config = Config::default();
        config.strips.push(StripConfig::default());
        config.strips[0].brightness = Some(101);
        assert!(validate(&mut config).is_err());
    }

    #[test]
    fn reject_bad_gamma() {
        let mut config = Config::default();
        config.strips.push(StripConfig::default());
        config.strips[0].gamma = Some(0.1);
        assert!(validate(&mut config).is_err());
    }

    #[test]
    fn reject_duplicate_gpio() {
        let mut config = Config::default();
        config.strips.push(StripConfig {
            gpio: Some(DEFAULT_GPIO),
            ..Default::default()
        });
        config.strips.push(StripConfig {
            gpio: Some(DEFAULT_GPIO),
            ..Default::default()
        });
        let err = validate(&mut config).unwrap_err();
        assert!(err.message.contains("gpio"), "{err}");
    }

    #[test]
    fn reject_chain_not_permutation() {
        let mut config = Config::default();
        config.strips.push(StripConfig::default());
        config.strips[0].chain = Some(vec![Side::Top, Side::Top, Side::Right, Side::Bottom]);
        assert!(validate(&mut config).is_err());
    }

    #[test]
    fn reject_unsupported_display_model() {
        let mut config = Config::default();
        config.display.model = "oled128".to_string();
        assert!(validate(&mut config).is_err());
    }

    #[test]
    fn reject_st7789_bad_resolution() {
        let mut config = Config::default();
        config.display.model = "st7789".to_string();
        config.display.width = Some(100);
        config.display.height = Some(100);
        assert!(validate(&mut config).is_err());
    }

    #[test]
    fn accept_st7789_resolutions() {
        for (w, h) in ST7789_RES {
            let mut config = Config::default();
            config.display.model = "st7789".to_string();
            config.display.width = Some(w);
            config.display.height = Some(h);
            validate(&mut config).unwrap();
        }
    }

    #[test]
    fn side_wire_indices() {
        assert_eq!(Side::Top.index(), 0);
        assert_eq!(Side::Right.index(), 1);
        assert_eq!(Side::Bottom.index(), 2);
        assert_eq!(Side::Left.index(), 3);
        assert_eq!(Side::from_index(3), Some(Side::Left));
        assert_eq!(Side::from_index(4), None);
    }

    #[test]
    fn reverse_flags_roundtrip() {
        let reverse = Reverse {
            top: true,
            right: false,
            bottom: true,
            left: false,
        };
        assert_eq!(reverse.flags(), 0b0101);
        assert_eq!(Reverse::from_flags(reverse.flags()), reverse);
    }

    #[test]
    fn leds_array_roundtrip() {
        let leds = Leds::from_array([1, 2, 3, 4]);
        assert_eq!(leds.total(), 10);
        assert_eq!(leds.get(Side::Bottom), 3);
        assert_eq!(Leds::from_array(leds.as_array()), leds);
    }

    #[test]
    fn migrate_v1_plain() {
        let text = r#"
[strip]
gpio = 4

[strip.leds]
top = 32
right = 18
bottom = 32
left = 18
"#;
        let migrated = migrate_v1_to_v2(text).unwrap();
        let config = parse(&migrated).unwrap();
        assert_eq!(config.strips.len(), 1);
        assert_eq!(config.strips[0].leds.unwrap().top, 32);
        assert_eq!(config.strips[0].gpio, Some(4));
        assert_eq!(
            config.strips[0].chain.as_deref(),
            Some([Side::Left, Side::Top, Side::Right, Side::Bottom].as_slice())
        );
    }

    #[test]
    fn migrate_v1_serpentine() {
        let text = r#"
[strip]
serpentine = true

[strip.leds]
top = 10
"#;
        let migrated = migrate_v1_to_v2(text).unwrap();
        let config = parse(&migrated).unwrap();
        let strip = &config.strips[0];
        let reverse = strip.reverse.unwrap();
        assert!(reverse.top && reverse.bottom);
        assert!(!reverse.right && !reverse.left);
    }

    #[test]
    fn migrate_v2_is_noop() {
        let text = "[daemon]\nfps = 25\n";
        assert_eq!(migrate_v1_to_v2(text).unwrap(), text);
    }

    #[test]
    fn reject_mixed_v1_v2() {
        let text = "[strip]\ngpio = 4\n[[strips]]\n";
        assert!(migrate_v1_to_v2(text).is_err());
    }

    #[test]
    fn reject_bad_button_action() {
        let mut config = Config::default();
        config.buttons.push(ButtonConfig {
            gpio: 9,
            action: "explode".to_string(),
            debounce_ms: 30,
            strip: None,
        });
        assert!(validate(&mut config).is_err());
    }

    #[test]
    fn button_gpio_collision() {
        let mut config = Config::default();
        config.strips.push(StripConfig::default());
        config.strips[0].gpio = Some(9);
        config.buttons.push(ButtonConfig {
            gpio: 9,
            action: "next_mode".to_string(),
            debounce_ms: 30,
            strip: None,
        });
        assert!(validate(&mut config).is_err());
    }

    #[test]
    fn too_many_strips() {
        let mut config = Config::default();
        for gpio in [5, 6, 7] {
            config.strips.push(StripConfig {
                gpio: Some(gpio),
                ..Default::default()
            });
        }
        assert!(validate(&mut config).is_err());
    }

    #[test]
    fn daemon_port_optional_and_validated() {
        // Absent port: auto-detection.
        let mut config = Config::default();
        assert_eq!(config.daemon.port, None);
        validate(&mut config).unwrap();
        // Empty port is rejected.
        let mut config = Config::default();
        config.daemon.port = Some(String::new());
        assert!(validate(&mut config).is_err());
        // A real port survives a round trip through TOML.
        let mut config = Config::default();
        config.daemon.port = Some("/dev/ttyACM0".to_string());
        validate(&mut config).unwrap();
        let toml = toml::to_string(&config).unwrap();
        let back: Config = toml::from_str(&toml).unwrap();
        assert_eq!(back.daemon.port.as_deref(), Some("/dev/ttyACM0"));
    }
}
