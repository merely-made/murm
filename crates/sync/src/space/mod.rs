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

pub(crate) trait SpaceStream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> SpaceStream for T {}

pub(crate) type BoxedStream = Box<dyn SpaceStream>;

pub(crate) fn lane_key(lane: &[u8]) -> [u8; 32] {
    *p2panda_core::Hash::digest(lane).as_bytes()
}
