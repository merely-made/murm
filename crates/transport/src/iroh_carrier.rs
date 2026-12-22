use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use iroh::EndpointAddr;
use iroh_tickets::endpoint::EndpointTicket;
use zeroize::Zeroizing;

mod bind_ips;
pub(crate) mod blob_protocols;
pub(crate) mod bounded_accept;
#[cfg(feature = "noise")]
mod native_security;
pub(crate) mod open_connections;
mod stream;

pub use bind_ips::BindIps;
pub use bounded_accept::{BoundedAcceptHandle, BoundedAcceptStats};
pub use stream::IrohStream;
pub(crate) use stream::{QueuedStream, StreamQueueHandler};

use crate::peer_route::{PeerPath, peer_addr};
use crate::{PeerID, TransportError};

pub trait RawConnect: Send + Sync {
    fn connect_raw(
        &self,
        peer: PeerID,
        alpn: &[u8],
    ) -> impl std::future::Future<Output = Result<iroh::endpoint::Connection, TransportError>> + Send;
}

impl RawConnect for crate::IrohTransport {
    fn connect_raw(
        &self,
        peer: PeerID,
        alpn: &[u8],
    ) -> impl std::future::Future<Output = Result<iroh::endpoint::Connection, TransportError>> + Send
    {
        crate::IrohTransport::connect_raw(self, peer, alpn)
    }
}

impl<T: RawConnect> RawConnect for std::sync::Arc<T> {
    fn connect_raw(
        &self,
        peer: PeerID,
        alpn: &[u8],
    ) -> impl std::future::Future<Output = Result<iroh::endpoint::Connection, TransportError>> + Send
    {
        (**self).connect_raw(peer, alpn)
    }
}

#[cfg(test)]
mod raw_connect_tests {
    use super::RawConnect;

    fn takes(_: &impl RawConnect) {}

    #[allow(dead_code)]
    fn an_arc_of_the_carrier_is_a_raw_connect(carrier: &std::sync::Arc<crate::IrohTransport>) {
        takes(carrier);
    }
}

pub(crate) type HeldSeed = Box<Zeroizing<[u8; 32]>>;

pub(crate) fn hold(seed: &[u8; 32]) -> HeldSeed {
    let mut held = Box::new(Zeroizing::new([0u8; 32]));
    held.copy_from_slice(seed);
    held
}

const RELAY_WAIT: Duration = Duration::from_secs(10);

pub(crate) async fn endpoint_addr(endpoint: &iroh::Endpoint) -> EndpointAddr {
    if endpoint.bound_sockets().is_empty() {
        let _ = tokio::time::timeout(RELAY_WAIT, endpoint.online()).await;
        return endpoint.addr();
    }
    let mut addr = endpoint.addr();
    let wait = !endpoint
        .bound_sockets()
        .iter()
        .all(|s| s.ip().is_loopback());
    for _ in 0..if wait { 40 } else { 0 } {
        if addr.ip_addrs().any(|a| !a.ip().is_loopback()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
        addr = endpoint.addr();
    }
    for sock in endpoint.bound_sockets() {
        let dial = if sock.ip().is_unspecified() {
            let ip = if sock.is_ipv4() {
                IpAddr::V4(Ipv4Addr::LOCALHOST)
            } else {
                IpAddr::V6(Ipv6Addr::LOCALHOST)
            };
            SocketAddr::new(ip, sock.port())
        } else {
            sock
        };
        addr = addr.with_ip_addr(dial);
    }
    addr
}

pub fn parse_ticket(ticket: &str) -> Result<(PeerID, EndpointAddr), TransportError> {
    let ticket: EndpointTicket = ticket
        .trim()
        .parse()
        .map_err(|e| TransportError::Backend(format!("parse ticket: {e}")))?;
    let addr = EndpointAddr::from(ticket);
    let peer = PeerID::from_bytes(addr.id.as_bytes())
        .map_err(|e| TransportError::Backend(format!("ticket peer id: {e}")))?;
    Ok((peer, addr))
}

fn remote_key(peer: PeerID) -> Result<iroh::PublicKey, TransportError> {
    iroh::PublicKey::from_bytes(&peer.to_bytes())
        .map_err(|e| TransportError::Backend(format!("peer key: {e}")))
}

pub(crate) async fn peer_ticket(
    endpoint: &iroh::Endpoint,
    peer: PeerID,
) -> Result<Option<String>, TransportError> {
    let id = remote_key(peer)?;
    let Some(info) = endpoint.remote_info(id).await else {
        return Ok(None);
    };
    let mut addrs: Vec<_> = info.into_addrs().map(|addr| addr.into_addr()).collect();
    if addrs.is_empty() {
        return Ok(None);
    }
    addrs.sort_by_key(|addr| format!("{addr:?}"));
    let addr = EndpointAddr::from_parts(id, addrs);
    Ok(Some(EndpointTicket::from(addr).to_string()))
}

pub(crate) async fn peer_paths(
    endpoint: &iroh::Endpoint,
    peer: PeerID,
) -> Result<Vec<PeerPath>, TransportError> {
    let id = remote_key(peer)?;
    let Some(info) = endpoint.remote_info(id).await else {
        return Ok(Vec::new());
    };
    let mut paths: Vec<PeerPath> = info
        .addrs()
        .map(|addr| PeerPath {
            addr: peer_addr(addr.addr()),
            active: matches!(addr.usage(), iroh::endpoint::TransportAddrUsage::Active),
        })
        .collect();
    paths.sort_by(|a, b| a.addr.cmp(&b.addr));
    Ok(paths)
}
