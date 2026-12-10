// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Noise: an encrypted, mutually authenticated **session layer** that composes
//! over any byte stream.
//!
//! ## What this is, and what it is not
//!
//! This is not a carrier competing with the iroh lane. iroh is the byte plane:
//! it owns QUIC, NAT traversal, relays, and discovery, and nothing here moves
//! bytes off it. What the [Noise Protocol Framework](https://noiseprotocol.org/)
//! adds is a second, *application-layer* handshake that runs **inside** a
//! stream the carrier already opened.
//!
//! [`handshake`] is generic over `S: AsyncRead + AsyncWrite + Unpin`, which is
//! the whole design. Hand it an iroh stream and you get Noise over iroh; hand
//! it a TCP stream and you get the standalone case ([`NoiseListener`]); hand it
//! a Reticulum link and you get Noise over the mesh. The layer never learns
//! what is underneath it.
//!
//! ## What composing it over iroh buys
//!
//! Iroh already encrypts traffic end to end, including through its relays.
//! Inner Noise supplies an independent application identity and trust boundary,
//! or protects a channel through an application proxy that terminates an outer
//! connection. It is not needed to hide iroh plaintext from its relay.
//!
//! **Layered identity.** This is the part worth being precise about, because
//! the two keys answer different questions:
//!
//! - The **carrier identity** (iroh's endpoint key, an Ed25519 public half)
//!   answers *where do packets go*. It is routing and traversal machinery, it
//!   is visible to relays, and it is long-lived because reachability depends on
//!   its stability.
//! - The **Noise identity** (whatever keypair is passed to [`handshake`])
//!   answers *who is speaking*. It can be a persona, one agent acting for a
//!   persona, or an identity that exists only for this session.
//!
//! Collapsing them is a choice, not a default: pass the same keypair and you
//! get one identity in two places. A child or ephemeral application key can be
//! independent of the carrier key. The remote carrier endpoint still knows
//! which endpoint it reached; this separation does not hide that network path.
//!
//! ## libp2p's Noise spec
//!
//! The handshake is libp2p's (`libp2p/specs`, `noise/README.md`), so a peer
//! built on rust-libp2p's `libp2p-noise` completes it with this code
//! (carriers_under_iroh D3; the reference test is in
//! `testing/transport-conformance`). Every detail below is the spec's:
//!
//! - **The suite** ([`NOISE_PARAMS`]) is `Noise_XX_25519_ChaChaPoly_SHA256`,
//!   with an empty prologue. `XX` is the mutual-unknown pattern: neither side
//!   needs the other's key in advance, both transmit theirs encrypted during
//!   the handshake, and both end up holding the other's proven static key.
//! - **Framing** ([`stream`]): every Noise message, handshake and transport
//!   alike, follows a 2-byte big-endian length.
//! - **Identity**: Noise proves an X25519 static key; Mere's [`PeerID`] is an
//!   Ed25519 key. Messages two and three carry a `NoiseHandshakePayload`, the
//!   sender's Ed25519 key and its signature over the sender's static key;
//!   message one carries nothing. See [`payload`].
//!
//! Each session makes a fresh static key, which the spec permits and
//! rust-libp2p does; only the Ed25519 identity lasts.
//!
//! The caller must still check the intended peer or explicitly establish and
//! persist a trust-on-first-use decision; XX does not perform either policy
//! operation by itself.
//!
//! What follows the handshake is Murm's own: the initiator declares its
//! protocol as the first message inside the session ([`secure_initiator`]),
//! where libp2p would run multistream-select.
//!
//! ## On SHA-256, since our stack is BLAKE3
//!
//! The hash is part of the suite name and is **not negotiated**: libp2p's spec
//! names one suite, and both ends use it or they do not interoperate. BLAKE3
//! is our *content addressing* choice, which is ours precisely because it
//! never appears on a wire. SHA-256 here is *wire description*, which the spec
//! dictates.

mod facts;
mod payload;
mod stream;

#[cfg(test)]
mod tests;

use std::net::SocketAddr;
use std::sync::Arc;

use snow::{Builder, HandshakeState};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use zeroize::Zeroize;

use identity::Ed25519Keypair;

use crate::{AcceptedSession, Alpn, IngressContext, PeerID, TransportError};

pub use facts::{NOISE_PROFILE, NOISE_PROFILE_VERSION, NoiseHandshakeFacts, NoiseSessionFacts};
pub use payload::ProofError;
pub use stream::NoiseStream;

/// The Noise suite this layer speaks, libp2p's only one. Not negotiated: a
/// peer built against a different suite cannot complete a handshake, by
/// design.
pub const NOISE_PARAMS: &str = "Noise_XX_25519_ChaChaPoly_SHA256";

fn backend(context: &str, error: impl std::fmt::Display) -> TransportError {
    TransportError::Backend(format!("noise: {context}: {error}"))
}

/// Write one handshake message carrying `payload`.
async fn send_message<S>(
    state: &mut HandshakeState,
    inner: &mut S,
    payload: &[u8],
    scratch: &mut [u8],
) -> Result<(), TransportError>
where
    S: AsyncWrite + Unpin,
{
    let written = state
        .write_message(payload, scratch)
        .map_err(|e| backend("handshake write", e))?;
    stream::write_frame(inner, &scratch[..written])
        .await
        .map_err(|e| backend("frame write", e))
}

/// Read one handshake message, returning the payload it carried.
async fn receive_message<S>(
    state: &mut HandshakeState,
    inner: &mut S,
    scratch: &mut [u8],
) -> Result<Vec<u8>, TransportError>
where
    S: AsyncRead + Unpin,
{
    let frame = stream::read_frame_limited(inner, scratch.len())
        .await
        .map_err(|e| backend("frame read", e))?;
    let read = state
        .read_message(&frame, scratch)
        .map_err(|e| backend("handshake read", e))?;
    Ok(scratch[..read].to_vec())
}

/// Check a peer's payload against the static key its message just proved.
fn verify_payload(state: &HandshakeState, theirs: &[u8]) -> Result<PeerID, TransportError> {
    let remote_static = state
        .get_remote_static()
        .ok_or_else(|| backend("peer identity", "no static key after its message"))?;
    payload::verify(theirs, remote_static).map_err(|e| backend("peer identity", e))
}

/// Run libp2p's Noise `XX` handshake over `inner`.
///
/// This is the composable core: `inner` is any byte stream, so the same call
/// secures an iroh stream, a TCP socket, or a Reticulum link.
///
/// `identity` is the keypair this side proves to the peer, and it is
/// deliberately a parameter rather than the carrier's key. Passing a distinct
/// keypair -- [`Ed25519Keypair::derive_child`] for a durable application
/// identity, [`Ed25519Keypair::generate`] for one that lives only as long as
/// the session -- is what makes the identity a *layer* rather than a second
/// copy of the carrier's. Passing the carrier's own keypair is legitimate and
/// collapses the two.
///
/// The returned stream is encrypted and the returned [`PeerID`] is proven, not
/// claimed.
///
/// # Errors
/// [`TransportError::Backend`] when the stream fails, a handshake message is
/// malformed or over the size limit, or the peer's payload does not prove its
/// identity.
pub async fn handshake<S>(
    identity: &Ed25519Keypair,
    inner: S,
    initiator: bool,
) -> Result<(NoiseStream<S>, PeerID), TransportError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (stream, facts) = handshake_with_facts(identity, inner, initiator).await?;
    Ok((stream, facts.peer()))
}

/// Run the handshake and retain its verified binding.
///
/// The handshake hash is fresh per connection, as the static keys are.
/// Both roles receive the same role-ordered participant identities and hash.
/// Expected-peer checks and authorization remain the caller's responsibility.
///
/// # Errors
/// [`TransportError::Backend`] when the stream fails, a handshake message is
/// malformed or over the size limit, or the peer's payload does not prove its
/// identity.
pub async fn handshake_with_facts<S>(
    identity: &Ed25519Keypair,
    inner: S,
    initiator: bool,
) -> Result<(NoiseStream<S>, NoiseHandshakeFacts), TransportError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    handshake_limited(identity, inner, initiator, stream::MAX_MESSAGE).await
}

pub(super) async fn handshake_limited<S>(
    identity: &Ed25519Keypair,
    mut inner: S,
    initiator: bool,
    max_message: usize,
) -> Result<(NoiseStream<S>, NoiseHandshakeFacts), TransportError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let params = NOISE_PARAMS.parse().map_err(|e| backend("params", e))?;
    let builder = Builder::new(params);
    // A static key made for this session alone: the identity key vouches for
    // it, so it need not last, and the spec permits one per session.
    let mut local = builder
        .generate_keypair()
        .map_err(|e| backend("static key", e))?;
    let built = builder
        .local_private_key(&local.private)
        .and_then(|builder| {
            if initiator {
                builder.build_initiator()
            } else {
                builder.build_responder()
            }
        });
    local.private.zeroize();
    let mut state = built.map_err(|e| backend("build", e))?;
    let ours = payload::encode(identity, &local.public);

    // XX is three messages: -> e; <- e, ee, s, es; -> s, se. The second and
    // third carry their sender's payload, each checked as soon as it arrives,
    // and the first carries none.
    let mut scratch = vec![0u8; max_message];
    let peer = if initiator {
        send_message(&mut state, &mut inner, &[], &mut scratch).await?;
        let theirs = receive_message(&mut state, &mut inner, &mut scratch).await?;
        let peer = verify_payload(&state, &theirs)?;
        send_message(&mut state, &mut inner, &ours, &mut scratch).await?;
        peer
    } else {
        let first = receive_message(&mut state, &mut inner, &mut scratch).await?;
        if !first.is_empty() {
            return Err(backend(
                "handshake read",
                "the first message carries a payload",
            ));
        }
        send_message(&mut state, &mut inner, &ours, &mut scratch).await?;
        let theirs = receive_message(&mut state, &mut inner, &mut scratch).await?;
        verify_payload(&state, &theirs)?
    };
    drop(scratch);

    // Both sides derive the same hash, which names this handshake alone.
    let handshake_hash: [u8; 32] = state
        .get_handshake_hash()
        .try_into()
        .map_err(|_| backend("handshake hash", "unexpected SHA-256 hash length"))?;
    let session = state
        .into_transport_mode()
        .map_err(|e| backend("transport mode", e))?;
    // The setup I/O adapter enforces its small frame cap before allocation.
    // The completed stream keeps the original application frame budget.
    let stream = NoiseStream::new(inner, session);

    let local = PeerID::from_public_key(identity.public_key());
    let (initiator_peer, responder_peer) = if initiator {
        (local, peer)
    } else {
        (peer, local)
    };
    Ok((
        stream,
        NoiseHandshakeFacts {
            initiator: initiator_peer,
            responder: responder_peer,
            handshake_hash,
            local_is_initiator: initiator,
        },
    ))
}

/// Secure a stream the carrier already opened, and announce a protocol.
///
/// The composition this module exists for: the carrier dialled and knows where
/// the bytes go; this adds the second handshake inside. Over iroh that means
/// the carrier already selected its ALPN. `alpn` here is a second, encrypted
/// declaration, so an opaque outer protocol may carry another inner service.
///
/// # Errors
/// [`TransportError::Backend`] when the stream fails, a handshake message is
/// malformed or over the size limit, or the peer's payload does not prove its
/// identity, or
/// the protocol declaration cannot be written.
pub async fn secure_initiator<S>(
    identity: &Ed25519Keypair,
    inner: S,
    alpn: &Alpn,
) -> Result<(NoiseStream<S>, PeerID), TransportError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (stream, facts) = secure_initiator_with_facts(identity, inner, alpn).await?;
    Ok((stream, facts.peer()))
}

/// [`secure_initiator`] retaining verified handshake and protocol facts.
///
/// The wire is [`secure_initiator`]'s. This adapter output can be bound to admission while
/// leaving the original carrier authentication and shared link untouched.
///
/// # Errors
/// [`TransportError::Backend`] when the stream fails, a handshake message is
/// malformed or over the size limit, or the peer's payload does not prove its
/// identity, or
/// the protocol declaration cannot be written.
pub async fn secure_initiator_with_facts<S>(
    identity: &Ed25519Keypair,
    inner: S,
    alpn: &Alpn,
) -> Result<(NoiseStream<S>, NoiseSessionFacts), TransportError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut stream, handshake) = handshake_with_facts(identity, inner, true).await?;
    // Noise has no ALPN concept, so the protocol name is a framed message
    // inside the session. This authenticates the independent inner declaration.
    write_len_prefixed(&mut stream, alpn.as_bytes())
        .await
        .map_err(|e| backend("alpn write", e))?;
    Ok((
        stream,
        NoiseSessionFacts {
            handshake,
            protocol: alpn.clone(),
        },
    ))
}

/// The responder half of [`secure_initiator`], returning the protocol asked for.
///
/// # Errors
/// [`TransportError::Backend`] when the stream fails, a handshake message is
/// malformed or over the size limit, or the peer's payload does not prove its
/// identity, or
/// the protocol declaration is missing or over 512 bytes.
pub async fn secure_responder<S>(
    identity: &Ed25519Keypair,
    inner: S,
) -> Result<(NoiseStream<S>, PeerID, Alpn), TransportError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (stream, facts) = secure_responder_with_facts(identity, inner).await?;
    Ok((stream, facts.peer(), facts.protocol().clone()))
}

/// [`secure_responder`] retaining verified handshake and protocol facts.
///
/// # Errors
/// [`TransportError::Backend`] when the stream fails, a handshake message is
/// malformed or over the size limit, or the peer's payload does not prove its
/// identity, or
/// the protocol declaration is missing or over 512 bytes.
pub async fn secure_responder_with_facts<S>(
    identity: &Ed25519Keypair,
    inner: S,
) -> Result<(NoiseStream<S>, NoiseSessionFacts), TransportError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut stream, handshake) = handshake_with_facts(identity, inner, false).await?;
    let alpn = read_len_prefixed(&mut stream, 512)
        .await
        .map_err(|e| backend("alpn read", e))?;
    Ok((
        stream,
        NoiseSessionFacts {
            handshake,
            protocol: Alpn::from_bytes(alpn),
        },
    ))
}

/// Open a standalone Noise session over TCP: connect, handshake, announce.
///
/// # Errors
/// As [`secure_initiator`], and when the TCP connection fails.
pub async fn connect_to(
    identity: &Ed25519Keypair,
    addr: SocketAddr,
    alpn: &Alpn,
) -> Result<(NoiseStream<TcpStream>, PeerID), TransportError> {
    let tcp = TcpStream::connect(addr)
        .await
        .map_err(|e| backend("tcp connect", e))?;
    secure_initiator(identity, tcp, alpn).await
}

/// Accept one standalone TCP session, returning the ALPN the peer asked for.
///
/// # Errors
/// As [`secure_responder`], and when the TCP accept fails.
pub async fn accept_from(
    identity: &Ed25519Keypair,
    listener: &TcpListener,
) -> Result<(NoiseStream<TcpStream>, PeerID, Alpn), TransportError> {
    let (tcp, _from) = listener
        .accept()
        .await
        .map_err(|e| backend("tcp accept", e))?;
    secure_responder(identity, tcp).await
}

/// Write a 2-byte-length-prefixed message *inside* the encrypted session.
///
/// The Noise framing below carries whole messages, but a byte-stream reader
/// still needs to know where one logical message ends, so short control
/// messages (the ALPN) carry their own length.
pub(crate) async fn write_len_prefixed<S>(stream: &mut S, message: &[u8]) -> std::io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    let length = u16::try_from(message.len())
        .map_err(|_| std::io::Error::other("control message exceeds 65535"))?;
    stream.write_all(&length.to_be_bytes()).await?;
    stream.write_all(message).await?;
    stream.flush().await
}

/// Read a length-prefixed control message, refusing anything over `max`.
pub(crate) async fn read_len_prefixed<S>(stream: &mut S, max: usize) -> std::io::Result<Vec<u8>>
where
    S: AsyncRead + Unpin,
{
    let mut length = [0u8; 2];
    stream.read_exact(&mut length).await?;
    let length = usize::from(u16::from_be_bytes(length));
    if length > max {
        return Err(std::io::Error::other(format!(
            "control message of {length} bytes exceeds the {max}-byte limit"
        )));
    }
    let mut message = vec![0u8; length];
    stream.read_exact(&mut message).await?;
    Ok(message)
}

/// A TCP listener that speaks Noise: the standalone deployment, for links with
/// no carrier under them.
///
/// Deliberately **not** a [`Transport`](crate::Transport). A `Transport` dials
/// by [`PeerID`] because it owns discovery, and this owns none: it dials by
/// address, and an address has to come from somewhere else. Implementing the
/// trait would have meant a `connect` that always fails, which is a tell that
/// the trait is the wrong fit -- and it would have positioned Noise as a rival
/// byte plane to iroh, which it is not. Over iroh, use [`secure_initiator`] /
/// [`secure_responder`] on a stream the carrier opened.
pub struct NoiseListener {
    identity: Ed25519Keypair,
    listener: Arc<TcpListener>,
    local: PeerID,
    /// Sessions accepted while waiting for a different ALPN.
    parked: Mutex<Vec<(NoiseStream<TcpStream>, PeerID, Alpn)>>,
}

impl NoiseListener {
    /// Bind a standalone Noise listener on `addr`, proving `identity`.
    ///
    /// # Errors
    /// [`TransportError::Backend`] when `addr` cannot be bound.
    pub async fn bind(identity: Ed25519Keypair, addr: SocketAddr) -> Result<Self, TransportError> {
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|e| backend("bind", e))?;
        Ok(Self {
            local: PeerID::from_public_key(identity.public_key()),
            identity,
            listener: Arc::new(listener),
            parked: Mutex::new(Vec::new()),
        })
    }

    /// The identity this listener proves to peers.
    pub fn local_peer_id(&self) -> PeerID {
        self.local
    }

    /// The address actually bound, which matters when binding port 0.
    ///
    /// # Errors
    /// [`TransportError::Backend`] when the socket has no local address.
    pub fn local_addr(&self) -> Result<SocketAddr, TransportError> {
        self.listener
            .local_addr()
            .map_err(|e| backend("local addr", e))
    }

    /// Connect to a peer at a known address.
    ///
    /// # Errors
    /// As [`connect_to`].
    pub async fn connect_addr(
        &self,
        addr: SocketAddr,
        alpn: &Alpn,
    ) -> Result<(NoiseStream<TcpStream>, PeerID), TransportError> {
        connect_to(&self.identity, addr, alpn).await
    }

    /// Accept the next session for `alpn`, parking any other ALPN's session
    /// for a later caller rather than dropping it.
    ///
    /// # Errors
    /// As [`accept_from`], for any session accepted while waiting.
    pub async fn accept_alpn(
        &self,
        alpn: &Alpn,
    ) -> Result<AcceptedSession<NoiseStream<TcpStream>>, TransportError> {
        let already_parked = {
            let mut parked = self.parked.lock().await;
            parked
                .iter()
                .position(|(_, _, a)| a == alpn)
                .map(|index| parked.remove(index))
                .map(|(stream, peer, _)| (stream, peer))
        };

        let (stream, peer) = match already_parked {
            Some(session) => session,
            None => loop {
                let (stream, peer, got) = accept_from(&self.identity, &self.listener).await?;
                if &got == alpn {
                    break (stream, peer);
                }
                self.parked.lock().await.push((stream, peer, got));
            },
        };

        Ok(AcceptedSession::new(
            stream,
            alpn.clone(),
            // Proven by the handshake payload, never taken from application bytes.
            Some(peer),
            IngressContext::noise(),
        ))
    }
}
