//! Link abstraction: the transport from the daemon to the firmware.
//!
//! [`NullLink`] discards everything (headless tests); the real serial backend
//! lives in [`crate::serial`] and is plugged in by [`Daemon::run`]. The state
//! machine output flows through this trait so the daemon (and tests) can
//! observe or record outgoing messages.

use ambylight_protocol::Message;
use thiserror::Error;

/// Transport failure.
#[derive(Debug, Error)]
pub enum LinkError {
    /// The link is not connected.
    #[error("link not connected")]
    NotConnected,
    /// The outgoing queue is full; the message was dropped (the state machine
    /// already persisted the change, so a resync on reconnect restores it).
    #[error("link queue full")]
    Busy,
    /// Underlying I/O failed.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// A link that talks to the firmware.
pub trait Link: Send {
    /// Send one protocol message.
    fn send(&mut self, message: &Message) -> Result<(), LinkError>;
}

/// Discards every message; used until a real serial link exists.
#[derive(Debug, Default)]
pub struct NullLink;

impl Link for NullLink {
    fn send(&mut self, _message: &Message) -> Result<(), LinkError> {
        Ok(())
    }
}
