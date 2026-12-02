// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! What both iroh carriers share: the stream, the accept queues, the blobs
//! handlers, the connection count, the bind addresses, the held seed and the
//! questions asked of a bound `iroh::Endpoint`.
//!
//! [`P2pandaTransport`](crate::P2pandaTransport) gets its endpoint from
//! p2panda-net; [`IrohTransport`](crate::IrohTransport) binds its own. Both
//! read that endpoint the same way, here.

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
pub use stream::P2pandaStream;
pub(crate) use stream::{QueuedStream, StreamQueueHandler};

use crate::peer_route::{PeerPath, peer_addr};
use crate::{PeerID, TransportError};

/// A carrier that opens raw iroh connections for a Mere ALPN, salted as its
/// endpoint salts it: what [`BlobStore::fetch_from`](crate::BlobStore::fetch_from)
/// dials through. Both iroh carriers implement it.
pub trait RawConnect: Send + Sync {
    /// Open a raw iroh `Connection` to `peer` for `alpn`.
    fn connect_raw(
        &self,
        peer: PeerID,
        alpn: &[u8],
    ) -> impl std::future::Future<Output = Result<iroh::endpoint::Connection, TransportError>> + Send;
}

impl RawConnect for crate::P2pandaTransport {
    fn connect_raw(
        &self,
        peer: PeerID,
        alpn: &[u8],
    ) -> impl std::future::Future<Output = Result<iroh::endpoint::Connection, TransportError>> + Send
    {
        crate::P2pandaTransport::connect_raw(self, peer, alpn)
    }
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

/// Hosts hold a carrier in an `Arc` and pass `&self.transport` to blob fetch.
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

    /// The call shape graphshell and distillery use: `&Arc<carrier>`.
    #[allow(dead_code)]
    fn an_arc_of_either_carrier_is_a_raw_connect(
        old: &std::sync::Arc<crate::P2pandaTransport>,
        new: &std::sync::Arc<crate::IrohTransport>,
    ) {
        takes(old);
        takes(new);
    }
}

/// The seed a builder holds (vault lock ruling 51): boxed, so moving the
/// builder through `bind`'s futures moves a pointer, and the bytes stay in
/// one allocation, cleared when it drops. A `[u8; 32]` is `Copy`, and every
/// future frame that took one by value kept a copy.
pub(crate) type HeldSeed = Box<Zeroizing<[u8; 32]>>;

pub(crate) fn hold(seed: &[u8; 32]) -> HeldSeed {
    let mut held = Box::new(Zeroizing::new([0u8; 32]));
    held.copy_from_slice(seed);
    held
}

/// `endpoint`'s dialable address: iroh's candidates, after a brief wait for
/// interface discovery off loopback, plus wildcard binds rewritten to
/// loopback so same-machine peers dial even with no network up.
pub(crate) async fn endpoint_addr(endpoint: &iroh::Endpoint) -> EndpointAddr {
    // iroh discovers its direct (interface) addresses asynchronously just
    // after bind; give it a beat so the address carries the LAN
    // candidates a remote machine actually needs, not only the loopback
    // fallback below.
    let mut addr = endpoint.addr();
    // A loopback bind has no LAN candidates to wait for.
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
    // Wildcard binds are not dialable as-is; add their loopback rewrite
    // so same-machine pairs connect even on an interface-less host.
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

/// A ticket string's address and the peer it names.
pub(crate) fn parse_ticket(ticket: &str) -> Result<(PeerID, EndpointAddr), TransportError> {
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

/// The addresses `endpoint` holds for `peer` as a ticket, sorted so one
/// address set always yields one string; `None` when it holds none.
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

/// Every address `endpoint` holds for `peer`, each marked active when it
/// carries traffic now, sorted by address.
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
