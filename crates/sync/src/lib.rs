#![cfg_attr(doctest, doc = include_str!("../tests/doctests.md"))]
pub mod address_book;
pub mod advertisements;
mod carrier_limits;
mod group_key;
mod joined_space;
pub mod live;
pub mod overlay;
pub mod space;
mod stream_codec;
mod stream_sync;
pub mod sync_lane;

pub use address_book::MunimentAddressBook;
pub use carrier_limits::{StreamSyncOverrides, dial_timeout_for, setup_timeout_for};
pub use group_key::GroupKeySync;
pub use joined_space::JoinedSpace;
pub use live::{LiveClosed, LiveSender};
pub use murm_overlay::{CarrierHandle, Gossip};
pub use overlay::{GossipHandle, IrohOverlay, KnownPeer, OverlayHost, sync_overlay_topic};
pub use space::{
    AfterHandshakeOutcome, CarrierPreference, DocumentGate, GossipPeers, PeerEvent, PeerFeed,
    PeerList, PeerSource, REDIAL_CEILING, SharedCarrier, SpaceGate, SpaceHost, SpaceHostBuilder,
    SpaceHostError, SpacePeer, SyncHooks, SyncHooksList, SyncRound, SyncStatus,
};
#[cfg(feature = "reticulum")]
pub use space::{GraphRadio, RadioEndpoint, RadioLeg};
pub use stickleback::JoinError;
pub use stream_sync::{
    MAX_DEADLINE, MAX_FRAME_BYTES, MAX_SESSION_BYTES, StreamSession, StreamSync, StreamSyncError,
    StreamSyncLimits, StreamSyncOutcome, processor_accept,
};
pub use transport::directory::{
    Directory, DoorError, DoorLimits, Offered, PersonaError, Presented, Uuid,
};
