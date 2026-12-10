// Copyright 2026 Mark Alan Boykin
// SPDX-License-Identifier: MPL-2.0

//! Bounded application stream relays over existing admitted Murm transports.
//!
//! Hosts inject live authorization, registered routes and a shared device
//! budget. This crate owns neither membership nor group keys. A relay takes
//! a carrier for the leg its clients reach it on and one for the leg it dials
//! targets on, and refuses to bridge a leg that hides its peers' view of this
//! host to one that shows them its address, unless its owner allows it
//! (layer_map D7). Beyond that it makes no host-location privacy claim: the
//! I2P acceptance gate remains separate.
//!
//! Every leg admits a peer with an [`Admission`] and dials with
//! [`Credentials`], under Notochord's secure v2 admission.

mod admission;
mod budget;
mod channel;
#[cfg(feature = "i2p")]
pub mod i2p;
mod leg;
mod pump;
mod session;

pub use admission::{Admission, Credentials};
pub use budget::{DeviceBudget, DeviceLimits, DeviceStats, FlowLimits};
pub use leg::{RelayLeg, RelayLegs};
pub use session::{RelayChannel, RelayGrant, RelayRequest, RelayService, RelayTarget};

/// Protocol registered by a host for this application stream service.
pub const RELAY_PROTOCOL: &[u8] = b"murm/relay/stream/v1";
/// Domain-separated protocol for the end-to-end recipient session.
pub const RECIPIENT_PROTOCOL: &[u8] = b"murm/relay/recipient/v1";

/// A refused or interrupted relay operation. Contains no private route/identity.
#[derive(Debug, thiserror::Error)]
pub enum RelayError {
    /// Invalid owner limits.
    #[error("invalid relay limits")]
    InvalidLimits,
    /// Device/session/byte allowance is exhausted.
    #[error("relay capacity exhausted")]
    Capacity,
    /// Current authority, target or lease does not allow forwarding.
    #[error("relay authority unavailable or expired")]
    Unauthorized,
    /// Carrier, security or admission failed. Details remain with that owner.
    #[error("relay session setup failed")]
    Setup,
    /// One leg's peers learn nothing that links to this host and the other's
    /// learn its address, or may, and the owner has not allowed it.
    #[error("relay legs would link a hidden leg to an address")]
    HiddenToAddress,
    /// Sanitized shared-gate facts: stage, capacity or peer/profile mismatch.
    #[error("relay secure setup failed: {0}")]
    SecureSetup(transport::security::SetupError),
    /// An established stream ended unexpectedly or failed.
    #[error("relay stream failed")]
    Io(#[from] std::io::Error),
}

#[cfg(test)]
mod tests;
