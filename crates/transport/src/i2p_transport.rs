// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! I2P as a [`Transport`]: one SAM stream per peer carrying a
//! [`noise`](crate::noise) session and [yamux](crate::mux), so a peer is a
//! proven [`PeerID`] rather than an I2P destination.
//!
//! An I2P destination is a routing alias ([`crate::i2p`]); it never becomes an
//! identity here. A connection runs the Noise `XX` handshake once, with this
//! transport's carrier key, and each yamux stream on it declares its ALPN, so
//! `accept` reports the initiator the connection's handshake proved and
//! `connect` refuses a responder that is not the peer it dialled.
//! `connect` opens a stream on the live connection to the peer, or dials one
//! first.
//!
//! [`NoiseListener`](crate::noise::NoiseListener) is not a `Transport` because
//! it owns no discovery. This one does, the way iroh's tickets do: a ticket
//! pairs a peer with its destination ([`I2pTransport::ticket`]), and
//! [`I2pTransport::add_peer_ticket`] learns it, so `connect` dials by `PeerID`.
//!
//! One task owns the session's accept (SAM asks that an accept is not
//! repeatedly cancelled and reissued) and sets up each SAM stream through the
//! accept gate, whose budgets count connections; a setup that stalls ends at
//! [`HANDSHAKE_TIMEOUT`], so one silent peer cannot hold the door. Streams are
//! routed to the queue for their ALPN, from any connection.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::Duration;

use identity::{CarrierKeypair, Ed25519Keypair};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};
use zeroize::Zeroize;

use crate::i2p::{I2pAddress, I2pSession};
use crate::mux::{Mux, MuxStream, Queues, Turns, queues};
use crate::security::{SetupLimits, SetupStats};
use crate::{
    AcceptedSession, Alpn, IngressContext, OutboundSession, PeerID, RateClass, Resolution,
    Transport, TransportError,
};

/// The prefix of an I2P peer ticket.
pub const TICKET_PREFIX: &str = "mi2p1.";
/// How long a connection may take to finish its Noise handshake and declare
/// yamux, and a stream to name its protocol.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long `connect` keeps retrying a destination that is not yet reachable:
/// a newly published service takes a while to reach the dialler's router.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(240);

type Inbound = AcceptedSession<MuxStream>;

fn backend(context: &str, error: impl std::fmt::Display) -> TransportError {
    TransportError::Backend(format!("i2p: {context}: {error}"))
}

/// A [`Transport`] over one SAM session.
pub struct I2pTransport {
    session: I2pSession,
    local: PeerID,
    peers: StdMutex<HashMap<PeerID, I2pAddress>>,
    queues: Queues,
    mux: Arc<Mux>,
    turns: Turns<PeerID>,
    connect_timeout: Duration,
    acceptor: Option<JoinHandle<()>>,
}

impl I2pTransport {
    /// Serve `alpns` over `session` as `key`. A session that does not publish
    /// only dials; `accept` then refuses every ALPN, and a stream the peer
    /// opens back on a dialled connection is reset.
    pub fn new(session: I2pSession, key: &impl CarrierKeypair, alpns: Vec<Alpn>) -> Self {
        let mut seed = key.keypair().to_seed();
        let identity = Arc::new(Ed25519Keypair::from_seed(seed));
        seed.zeroize();
        let alpns = if session.profile().publishes() {
            alpns
        } else {
            Vec::new()
        };
        let serving = !alpns.is_empty();
        let (inbound, queues) = queues(alpns, i2p_context());
        let limits = SetupLimits {
            timeout: HANDSHAKE_TIMEOUT,
            ..SetupLimits::default()
        };
        let mux = Mux::new(identity, inbound, Some(RateClass::Constrained), limits);
        let acceptor =
            serving.then(|| tokio::spawn(accept_loop(session.clone(), Arc::downgrade(&mux))));
        Self {
            session,
            local: mux.local_peer_id(),
            peers: StdMutex::new(HashMap::new()),
            queues,
            mux,
            turns: Turns::new(),
            connect_timeout: CONNECT_TIMEOUT,
            acceptor,
        }
    }

    /// Set up connections through fresh gates of `max_pending` setups each,
    /// accepted and dialled, under `limits`. Connections already set up keep
    /// running.
    #[must_use]
    pub fn with_setup(self, max_pending: usize, limits: SetupLimits) -> Self {
        self.mux.set_setup(max_pending, limits);
        self
    }

    /// Setup counters for accepted connections, one setup each.
    pub fn accept_setup_stats(&self) -> SetupStats {
        self.mux.accept_stats()
    }

    /// Setup counters for dialled connections, one setup each.
    pub fn dial_setup_stats(&self) -> SetupStats {
        self.mux.dial_stats()
    }

    /// How long `connect` retries an unreachable destination.
    pub fn with_connect_timeout(mut self, connect_timeout: Duration) -> Self {
        self.connect_timeout = connect_timeout;
        self
    }

    /// This peer and its destination, for a dialler's [`Self::add_peer_ticket`].
    ///
    /// # Errors
    ///
    /// The session does not publish, or has ended.
    pub fn ticket(&self) -> Result<String, TransportError> {
        let address = self
            .session
            .address()
            .map_err(|error| backend("address", error))?;
        Ok(format!(
            "{TICKET_PREFIX}{}.{}",
            to_hex(&self.local.to_bytes()),
            address.as_str()
        ))
    }

    /// Learn a peer's destination from its ticket, returning the peer.
    ///
    /// # Errors
    ///
    /// The ticket is not an I2P peer ticket.
    ///
    /// # Panics
    ///
    /// Never: the peer map's lock is only held for an insert or a lookup.
    pub fn add_peer_ticket(&self, ticket: &str) -> Result<PeerID, TransportError> {
        let (peer, address) = parse_ticket(ticket)?;
        self.peers
            .lock()
            .expect("the peer map is never poisoned")
            .insert(peer, address);
        Ok(peer)
    }

    async fn open(&self, peer: PeerID, alpn: &Alpn) -> Result<MuxStream, TransportError> {
        if let Some(stream) = self.mux.reuse(peer, alpn).await? {
            return Ok(stream);
        }
        // A connect racing another to this peer waits for that dial.
        let _turn = self.turns.take(peer).await;
        if let Some(stream) = self.mux.reuse(peer, alpn).await? {
            return Ok(stream);
        }
        let address = self
            .peers
            .lock()
            .expect("the peer map is never poisoned")
            .get(&peer)
            .cloned()
            .ok_or_else(|| backend("connect", "no destination is known for this peer"))?;
        let stream = timeout(self.connect_timeout, async {
            loop {
                match self.session.connect(&address).await {
                    Ok(stream) => return Ok(stream),
                    Err(error) if !self.session.is_alive() => return Err(error),
                    Err(_) => sleep(Duration::from_secs(2)).await,
                }
            }
        })
        .await
        .map_err(|_| backend("connect", "the destination stayed unreachable"))?
        .map_err(|error| backend("connect", error))?;
        // The gate's deadline starts once the destination answers, as the
        // handshake's did.
        let handle = self
            .mux
            .dial(std::future::ready(Ok(stream)), Some(peer))
            .await?;
        self.mux.stream(&handle, alpn).await
    }
}

impl Drop for I2pTransport {
    fn drop(&mut self) {
        if let Some(acceptor) = self.acceptor.take() {
            acceptor.abort();
        }
    }
}

/// Split a ticket into its peer and destination.
///
/// # Errors
///
/// The ticket is not an I2P peer ticket.
pub fn parse_ticket(ticket: &str) -> Result<(PeerID, I2pAddress), TransportError> {
    let invalid = || backend("ticket", "not an I2P peer ticket");
    let (peer, address) = ticket
        .strip_prefix(TICKET_PREFIX)
        .and_then(|rest| rest.split_once('.'))
        .ok_or_else(invalid)?;
    let bytes = from_hex(peer).ok_or_else(invalid)?;
    let peer = PeerID::from_bytes(&bytes).map_err(|_| invalid())?;
    let address = I2pAddress::parse(address).map_err(|_| invalid())?;
    Ok((peer, address))
}

/// What an I2P stream's carrier knows: SAM streaming is reliable and ordered,
/// and garlic tunnels put it in the constrained class. Noise names the session
/// kind because Noise is what authenticates it. The other side learns this
/// end's destination, which links to nothing.
fn i2p_context() -> IngressContext {
    IngressContext::noise()
        .with_rate(RateClass::Constrained)
        .with_resolution(Resolution::Hidden)
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn from_hex(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64
        || !text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    let mut bytes = [0u8; 32];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(bytes)
}

async fn accept_loop(session: I2pSession, mux: Weak<Mux>) {
    while let Ok(stream) = session.accept().await {
        if !Mux::admit(&mux, stream) {
            return;
        }
    }
}

/// The name a published address carries for this carrier.
pub const CARRIER_NAME: &str = "i2p";

impl Transport for I2pTransport {
    fn carrier_context(&self) -> IngressContext {
        i2p_context()
    }

    type Stream = MuxStream;

    fn local_peer_id(&self) -> PeerID {
        self.local
    }

    async fn connect(&self, peer: PeerID, alpn: Alpn) -> Result<Self::Stream, TransportError> {
        self.open(peer, &alpn).await
    }

    async fn connect_session(
        &self,
        peer: PeerID,
        alpn: Alpn,
    ) -> Result<OutboundSession<Self::Stream>, TransportError> {
        let stream = self.open(peer, &alpn).await?;
        // The responder learns this side's key from the same proof.
        Ok(OutboundSession::new(
            stream,
            alpn,
            Some(self.local),
            None,
            i2p_context(),
        ))
    }

    /// An `i2p` address is the peer's ticket.
    async fn learn_address(
        &self,
        peer: PeerID,
        carrier: &str,
        endpoint: &str,
    ) -> Result<bool, TransportError> {
        if carrier != CARRIER_NAME {
            return Ok(false);
        }
        if parse_ticket(endpoint)?.0 != peer {
            return Err(backend("address", "the address names another peer"));
        }
        self.add_peer_ticket(endpoint)?;
        Ok(true)
    }

    async fn accept(&self, alpn: Alpn) -> Result<Inbound, TransportError> {
        self.queues.accept(&alpn).await
    }
}

#[cfg(all(test, feature = "test-identity"))]
#[path = "i2p_transport_tests.rs"]
mod tests;
