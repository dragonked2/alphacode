//! Native muse.ai integration for Alphacode.
//!
//! Muse.ai is a *stateful personal agent*, not a model inference endpoint: it
//! keeps its own conversation state, memory and tooling on the user's VM and is
//! reached over a Noise-encrypted WebSocket gateway. This module implements that
//! provider natively (HTTP auth + Noise-XX + protobuf), so no external CLI,
//! Python runtime or browser automation is required at run time.
//!
//! Login validates a user-selected session export and saves it in Alphacode's
//! credential store.

pub mod auth;
pub mod gateway;
pub mod login;
mod noise;
pub mod proto;

pub use auth::{StoredSession, normalize_cookie_header};
pub use gateway::{GatewayError, MAX_REPLY_WAIT, MuseGateway};

/// Canonical provider id, shared with the provider catalog entry.
pub const PROVIDER_ID: &str = "muse";
/// Human-facing name.
pub const DISPLAY_NAME: &str = "Muse.ai";

#[cfg(test)]
mod tests {
    #[test]
    fn module_exposes_stable_provider_identity() {
        assert_eq!(super::PROVIDER_ID, "muse");
        assert_eq!(super::DISPLAY_NAME, "Muse.ai");
    }
}
