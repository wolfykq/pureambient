//! NVS persistence: strip configs and runtime state (mode, brightness).
//!
//! The host pushes configuration over the link on every connection, but the
//! ESP must also come up standalone with the last known setup after a reboot
//! (stage F DoD: settings survive reboot). Strip config blobs use the wire
//! layout via `ambylight_strip_logic::{config_to_blob, config_from_blob}`, so
//! what is persisted is exactly what the protocol carries.

use ambylight_protocol::{StripConfig, MAX_STRIPS};
use ambylight_strip_logic::{config_from_blob, config_to_blob, CONFIG_BLOB_LEN};
use esp_idf_svc::hal::sys::{EspError, ESP_ERR_INVALID_ARG};
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};

/// NVS namespace for all firmware keys.
const NAMESPACE: &str = "ambylight";

/// Runtime state blob: mode id + one brightness byte per strip.
pub const STATE_LEN: usize = 1 + MAX_STRIPS;

/// Persisted runtime state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    /// Last applied mode id (0 = never set).
    pub mode_id: u8,
    /// Last brightness per strip (0..=100).
    pub brightness: [u8; MAX_STRIPS],
}

impl State {
    pub const fn new() -> Self {
        Self {
            mode_id: 0,
            brightness: [0; MAX_STRIPS],
        }
    }
}

/// Key for a strip config blob; `None` for ids outside the valid range.
fn cfg_key(strip_id: u8) -> Option<&'static str> {
    match strip_id {
        0 => Some("cfg0"),
        1 => Some("cfg1"),
        _ => None,
    }
}

const STATE_KEY: &str = "state";

/// NVS-backed persistent store.
pub struct Store {
    nvs: EspNvs<NvsDefault>,
}

impl Store {
    /// Open the `ambylight` namespace on the default NVS partition.
    pub fn open() -> Result<Self, EspError> {
        let partition = EspDefaultNvsPartition::take()?;
        let nvs = EspNvs::new(partition, NAMESPACE, true)?;
        Ok(Self { nvs })
    }

    /// Load a strip config; `None` when absent or malformed (malformed blobs
    /// are simply ignored — the host will push a fresh one).
    pub fn load_strip_config(&self, strip_id: u8) -> Option<StripConfig> {
        let key = cfg_key(strip_id)?;
        let mut buf = [0u8; CONFIG_BLOB_LEN];
        match self.nvs.get_blob(key, &mut buf) {
            Ok(Some(blob)) => config_from_blob(blob),
            _ => None,
        }
    }

    /// Persist a strip config.
    pub fn save_strip_config(&self, config: &StripConfig) -> Result<(), EspError> {
        let key = match cfg_key(config.strip_id) {
            Some(key) => key,
            None => {
                log::error!("store: strip id {} out of range", config.strip_id);
                return Err(EspError::from_infallible::<ESP_ERR_INVALID_ARG>());
            }
        };
        self.nvs.set_blob(key, &config_to_blob(config))
    }

    /// Load the runtime state; `None` when absent or malformed.
    pub fn load_state(&self) -> Option<State> {
        let mut buf = [0u8; STATE_LEN];
        match self.nvs.get_blob(STATE_KEY, &mut buf) {
            Ok(Some(blob)) if blob.len() == STATE_LEN => Some(State {
                mode_id: blob[0],
                // Length is checked above, so the conversion cannot fail.
                brightness: blob[1..].try_into().unwrap_or([0; MAX_STRIPS]),
            }),
            _ => None,
        }
    }

    /// Persist the runtime state.
    pub fn save_state(&self, state: &State) -> Result<(), EspError> {
        let mut buf = [0u8; STATE_LEN];
        buf[0] = state.mode_id;
        buf[1..].copy_from_slice(&state.brightness);
        self.nvs.set_blob(STATE_KEY, &buf)
    }
}
