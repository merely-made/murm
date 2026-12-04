// SPDX-License-Identifier: MIT OR Apache-2.0

//! The overlay's seam to an iroh endpoint it does not own.
//!
//! Upstream p2panda-net binds the endpoint here. In this crate a host binds it and implements
//! [`Carrier`]; [`CarrierHandle`] mounts the overlay on it.
mod carrier;
mod discovery;
mod handle;
#[cfg(test)]
mod tests;
pub(crate) mod user_data;

// Re-export useful iroh types.
pub use iroh::{EndpointAddr, RelayUrl};

pub use carrier::{
    Carrier, CarrierError, ConnectionDirection, ConnectionReport, RegistrationId, Signer,
};
pub use handle::{
    CarrierHandle, CarrierHandleBuilder, DEFAULT_OBSERVED_ADDRESS_CAPACITY,
    DEFAULT_OBSERVED_ADDRESS_TTL, EndpointError,
};
