// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Spaces on any carrier: one host service, peer sources, live sessions and
//! relay (murm_under_p2mere B4, decisions 42 to 45).
//!
//! A [`SpaceHost`] serves the space sync protocol, `murm/sync/v1`, once on
//! each of its carriers, for every lane a [`JoinedSpace`](crate::JoinedSpace)
//! joins on it. A host of several carriers proves one key on all of them and
//! dials a peer on the carriers in the order its [`CarrierPreference`] gives.
//! The dialer names the lane inside the secured session as BLAKE3 of the
//! lane id (decision 43). A lane the host does not hold is refused exactly as
//! a peer its hooks reject. Several graphs' hosts share one carrier, a device
//! alias, through a [`SharedCarrier`], which hands each stream to the host of
//! the graph the dialer names inside the carrier's encryption (layer_map D6).
//!
//! Peers come from a [`PeerSource`] (decision 42): gossip neighbours on the
//! iroh overlay ([`GossipPeers`]), invitation routes ([`PeerList`]), or a
//! public space's announces on Reticulum. A peer that dials in is synced
//! with too.
//!
//! Each peer gets one live [`StreamSync`](crate::StreamSync) session. Two
//! peers that dial each other at once keep the session the smaller peer id
//! dialed. An operation a session accepts is relayed to every other live
//! session (decision 44); each session sends an operation at most once, so
//! relay never echoes one back.

mod gate;
mod hooks;
mod host;
mod lane;
mod leg;
mod local;
mod peers;
mod preference;
#[cfg(feature = "reticulum")]
mod radio;
mod shared;
mod status;

use tokio::io::{AsyncRead, AsyncWrite};

pub(crate) use self::gate::gated_lane_key;
pub use self::gate::{DocumentGate, REDIAL_CEILING, SpaceGate};
pub use self::hooks::{AfterHandshakeOutcome, NodeId, SyncHooks, SyncHooksList};
pub use self::host::{SpaceHost, SpaceHostBuilder, SpaceHostError};
#[cfg(feature = "reticulum")]
pub use self::peers::AnnouncedPeers;
pub use self::peers::{GossipPeers, PeerEvent, PeerFeed, PeerList, PeerSource, SpacePeer};
pub use self::preference::CarrierPreference;
#[cfg(feature = "reticulum")]
pub use self::radio::{GraphRadio, RadioEndpoint, RadioLeg};
pub use self::shared::SharedCarrier;
pub use self::status::{SyncRound, SyncStatus};

pub(crate) use self::lane::{Arrival, Lane, LaneConfig, LaneEntry, MakeSession, SessionRunner};

/// A secured, admitted stream, whatever carrier it rides.
pub(crate) trait SpaceStream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> SpaceStream for T {}

pub(crate) type BoxedStream = Box<dyn SpaceStream>;

/// The 32 bytes a dialer sends to name a lane: BLAKE3 of the lane id.
pub(crate) fn lane_key(lane: &[u8]) -> [u8; 32] {
    *p2panda_core::Hash::digest(lane).as_bytes()
}
