// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The overlay host: `murm-overlay`'s address book, mDNS, discovery and
//! gossip mounted on an [`IrohTransport`](transport::IrohTransport) the host
//! already bound (murm_under_p2mere A3).
//!
//! The order is bind, mount, start (decision 9): the host binds the carrier;
//! [`IrohOverlayBuilder::mount`] creates the address book, adds its lookup to
//! the bound endpoint and feeds it from the carrier's connection outcomes,
//! then starts mDNS, discovery and gossip. The overlay never binds or closes
//! the endpoint itself; dropping it leaves the carrier up.

mod carrier;
mod host;
mod policy;
mod topics;

#[cfg(test)]
mod tests;

pub use carrier::IrohCarrier;
pub use host::{IrohOverlay, IrohOverlayBuilder};
pub use murm_overlay::discovery::DiscoveryConfig;
pub use murm_overlay::gossip::GossipHandle;
pub use murm_overlay::iroh_mdns::MdnsDiscoveryMode;
pub use policy::{HostPolicy, OverlayHost, RejectedPeerHint};
pub use topics::{KnownPeer, sync_overlay_topic};
