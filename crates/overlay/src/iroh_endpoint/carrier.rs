// SPDX-License-Identifier: MIT OR Apache-2.0

//! The trait a backend implements to carry the overlay.
//!
//! In upstream p2panda-net the overlay binds its own iroh endpoint. Here it does not: some host
//! (the "carrier") binds the endpoint, runs its accept loop and dials on the overlay's behalf. The
//! overlay salts its own protocol ids with the network id and asks the carrier to register and dial
//! those exact bytes, so nothing on the wire changes.
use std::sync::Arc;

use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use iroh::EndpointAddr;
use iroh::endpoint::{Connection, QuicTransportConfig};
use iroh::protocol::DynProtocolHandler;
use p2panda_core::Signature;

use crate::address_book::report::ConnectionOutcome;
use crate::{NetworkId, NodeId};

/// Error a carrier returns from a dial.
pub type CarrierError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// Signs this node's address records (D2: the overlay never holds a key).
///
/// The carrier builds it over the key its endpoint already holds. `None` when
/// it cannot sign, e.g. once the carrier is gone; the record is then not made.
pub type Signer = Arc<dyn Fn(&[u8]) -> Option<Signature> + Send + Sync + 'static>;

/// Names one [`Carrier::accept`] call, so only the overlay that made it can undo it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegistrationId(pub u64);

/// An iroh endpoint someone else bound, as the overlay needs it.
///
/// Implement this to run p2panda's address book, discovery, gossip, mDNS and log sync on an
/// endpoint the overlay does not own. Every protocol id passed in is already salted: register and
/// dial these bytes as given.
pub trait Carrier: Send + Sync + 'static {
    /// The bound endpoint. Gossip runs on it and the overlay adds its address lookup to it; the
    /// overlay never closes it or accepts on it.
    fn endpoint(&self) -> iroh::Endpoint;

    /// The network id the overlay salts its protocol ids with.
    fn network_id(&self) -> NetworkId;

    /// Hand incoming connections negotiating exactly `wire_alpn` to `handler`, replacing any
    /// earlier handler for it. The id is unique among this carrier's registrations.
    fn accept(&self, wire_alpn: Vec<u8>, handler: Box<dyn DynProtocolHandler>) -> RegistrationId;

    /// Stop handing connections for `wire_alpn` to the handler registered as `registration`. Does
    /// nothing once a later [`Carrier::accept`] replaced it: another overlay may be mounted by then.
    /// The overlay calls it for each of its protocols when it goes.
    fn stop_accepting(&self, wire_alpn: &[u8], registration: RegistrationId);

    /// Dial `addr` under exactly `wire_alpn`, with `config` in place of the carrier's QUIC
    /// settings when given. Report the result on [`Carrier::outcomes`].
    fn connect(
        &self,
        addr: EndpointAddr,
        wire_alpn: Vec<u8>,
        config: Option<QuicTransportConfig>,
    ) -> BoxFuture<'_, Result<Connection, CarrierError>>;

    /// One report per connection from now on, inbound and outbound, whichever protocol it was
    /// for. Lagging behind may drop reports; the stream ends when the carrier does.
    fn outcomes(&self) -> BoxStream<'static, ConnectionReport>;
}

/// Who opened a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionDirection {
    /// The remote node dialled this one.
    Inbound,
    /// This node dialled the remote.
    Outbound,
}

/// One connection's outcome, as the carrier saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionReport {
    /// The remote node.
    pub node_id: NodeId,
    /// Who opened it.
    pub direction: ConnectionDirection,
    /// Whether it was established.
    pub outcome: ConnectionOutcome,
    /// For an authenticated inbound connection, the remote's addresses as observed: a local dial
    /// hint, never a peer-signed record.
    pub observed: Option<EndpointAddr>,
}
