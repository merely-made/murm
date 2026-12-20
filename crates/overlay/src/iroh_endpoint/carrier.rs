use std::sync::Arc;

use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use iroh::EndpointAddr;
use iroh::endpoint::{Connection, QuicTransportConfig};
use iroh::protocol::DynProtocolHandler;
use p2panda_core::Signature;

use crate::address_book::report::ConnectionOutcome;
use crate::{NetworkId, NodeId};

pub type CarrierError = Box<dyn std::error::Error + Send + Sync + 'static>;

pub type Signer = Arc<dyn Fn(&[u8]) -> Option<Signature> + Send + Sync + 'static>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegistrationId(pub u64);

pub trait Carrier: Send + Sync + 'static {
    fn endpoint(&self) -> iroh::Endpoint;

    fn network_id(&self) -> NetworkId;

    fn accept(&self, wire_alpn: Vec<u8>, handler: Box<dyn DynProtocolHandler>) -> RegistrationId;

    fn stop_accepting(&self, wire_alpn: &[u8], registration: RegistrationId);

    fn connect(
        &self,
        addr: EndpointAddr,
        wire_alpn: Vec<u8>,
        config: Option<QuicTransportConfig>,
    ) -> BoxFuture<'_, Result<Connection, CarrierError>>;

    fn outcomes(&self) -> BoxStream<'static, ConnectionReport>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionDirection {
    Inbound,
    Outbound,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionReport {
    pub node_id: NodeId,
    pub direction: ConnectionDirection,
    pub outcome: ConnectionOutcome,
    pub observed: Option<EndpointAddr>,
}
