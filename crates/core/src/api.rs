//! Versioned daemon API types (JSON, one object per line over unix socket /
//! named pipe).
//!
//! The CLI, future TUI/GUI and the daemon share these types; field names are
//! stable and changing them requires an [`API_VERSION`] bump.

use serde::{Deserialize, Serialize};

/// Current API version; bumped on any breaking change.
pub const API_VERSION: u32 = 1;

/// Client → daemon request.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    /// Daemon liveness + version + uptime.
    Status,
    /// Connected monitors.
    Monitors,
    /// Configured strips with resolved state.
    Strips,
    /// Registered modes.
    Modes,
    /// Display configuration.
    Display,
    /// Button configuration.
    Buttons,
    /// Apply a mode (to one strip or all).
    SetMode {
        /// `None` = all strips.
        strip: Option<u8>,
        /// Mode name (see [`crate::modes::MODES`]).
        mode: String,
        /// Mode parameters (e.g. `color` for `static`).
        params: Vec<(String, String)>,
    },
    /// Adjust brightness (one strip or all).
    SetBrightness {
        /// `None` = all strips.
        strip: Option<u8>,
        /// 0..=100, percent.
        brightness: u8,
    },
    /// Reload the config file (SIGHUP equivalent).
    Reload,
    /// Subscribe to server-push events (status changes, button events).
    Subscribe,
}

/// Daemon → client response: one success payload or one error.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Response {
    /// `true` on success, `false` with [`Response::error`].
    pub ok: bool,
    /// Success payload (JSON value).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    /// Human-readable error message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Response {
    /// Successful response with arbitrary JSON payload.
    pub fn ok(data: serde_json::Value) -> Self {
        Self {
            ok: true,
            data: Some(data),
            error: None,
        }
    }

    /// Failed response.
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(message.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_roundtrip() {
        let request = Request::SetMode {
            strip: Some(0),
            mode: "static".to_string(),
            params: vec![("color".to_string(), "#ff8800".to_string())],
        };
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(
            json,
            r##"{"set_mode":{"strip":0,"mode":"static","params":[["color","#ff8800"]]}}"##
        );
        let decoded: Request = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, request);
    }

    #[test]
    fn response_omits_empty_fields() {
        let json = serde_json::to_string(&Response::ok(serde_json::json!({"fps": 30}))).unwrap();
        assert_eq!(json, r#"{"ok":true,"data":{"fps":30}}"#);
    }
}
