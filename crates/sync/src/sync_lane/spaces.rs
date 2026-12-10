// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Space sync: one service for every space a host holds
//! (murm_under_p2mere B3, decision 38).
//!
//! A holder serves one protocol, [`SPACE_SYNC_PROTOCOL`], for all its spaces.
//! On Reticulum that is one destination and one announce per node, and the
//! announce says nothing about which spaces the node holds. The dialer names
//! the space inside the Noise session, after the holder has proved the key
//! the invitation names, as the first frame it sends: a four-byte length (32)
//! and the 32-byte id.
//!
//! The holder's `select` rule sees the authenticated peer and the space id
//! together and returns the session to run, or nothing. Nothing is refused
//! exactly as a peer the rule does not admit: the stream is closed with no
//! reason, so a dialer cannot learn whether a holder holds a space it may
//! not join.
//!
//! A space whose owner marks it public (decision 41) is also findable without
//! an invitation: holders announce [`public_space_alpn`] for it, a joiner
//! watches that name, and the session still runs on the space sync protocol.

use std::future::Future;

use identity::Ed25519Keypair;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use transport::security::{
    NativeSecured, PreparedStream, ServiceSecurityPolicy, SessionSecurityFacts, SetupError,
    SetupGuard,
};
use transport::{AcceptedSession, Alpn, PeerID, Transport, TransportError};

use super::{Opened, SyncLane, SyncLaneError};
use crate::{StreamSession, StreamSyncLimits, StreamSyncOutcome};

/// The space sync protocol. Build the lane with [`space_sync_alpn`].
pub const SPACE_SYNC_PROTOCOL: &str = "murm/sync/v1";

/// Bytes that name a space or lane.
pub(crate) const SPACE_ID_LEN: usize = 32;

/// The name travels as one application frame: a four-byte big-endian length,
/// always 32, then the id. Setup on a native or plaintext stream meters
/// application frames, so a bare id would read as a bogus length.
const NAME_PREFIX: [u8; 4] = (SPACE_ID_LEN as u32).to_be_bytes();
const NAME_FRAME_LEN: usize = 4 + SPACE_ID_LEN;

/// The space sync protocol as an [`Alpn`].
pub fn space_sync_alpn() -> Alpn {
    Alpn::new(SPACE_SYNC_PROTOCOL)
}

/// The name holders of a public space announce, and joiners watch:
/// `murm/space/v1/<space id in hex>`.
///
/// Announcing it publishes that this node holds the space. Use it only for a
/// space its owner has marked public.
pub fn public_space_alpn(space: &[u8; SPACE_ID_LEN]) -> Alpn {
    let mut name = String::from("murm/space/v1/");
    for byte in space {
        name.push_str(&format!("{byte:02x}"));
    }
    Alpn::new(&name)
}

/// A space sync session secured and named, not yet admitted: its setup
/// deadline and budgets still hold until [`admit`](Self::admit).
pub(crate) struct Named<S> {
    pub(crate) stream: PreparedStream<S>,
    pub(crate) bounds: StreamSyncLimits,
    pub(crate) peer: PeerID,
    pub(crate) lane: [u8; SPACE_ID_LEN],
    guard: SetupGuard,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Named<S> {
    /// Run an admission check under the setup deadline. The future borrows
    /// only the setup guard, so it is `Send` whether or not the stream is
    /// `Sync`.
    pub(crate) fn within<'a, T>(
        &'a self,
        check: impl Future<Output = T> + 'a,
    ) -> impl Future<Output = Result<T, SyncLaneError>> + 'a {
        let guard = &self.guard;
        async move { Ok(guard.run(check).await?) }
    }

    /// Lift the setup limits and hand over the stream.
    pub(crate) fn admit(self) -> Result<(PreparedStream<S>, StreamSyncLimits), SyncLaneError> {
        self.guard.admitted()?;
        Ok((self.stream, self.bounds))
    }

    /// Refuse: the stream is poisoned and closed with no reason.
    pub(crate) fn refuse(self) -> SyncLaneError {
        self.guard.refused();
        SyncLaneError::Refused
    }
}

/// Read the frame that names the lane, under the setup deadline.
async fn read_name<S: AsyncRead + AsyncWrite + Unpin>(
    (mut stream, facts, guard): (PreparedStream<S>, SessionSecurityFacts, SetupGuard),
    bounds: StreamSyncLimits,
) -> Result<Named<S>, SyncLaneError> {
    let Some(peer) = facts.peer() else {
        guard.refused();
        return Err(SetupError::Security.into());
    };
    let mut frame = [0u8; NAME_FRAME_LEN];
    if let Err(error) = guard.run(stream.read_exact(&mut frame)).await? {
        guard.refused();
        return Err(TransportError::Io(error).into());
    }
    if frame[..4] != NAME_PREFIX {
        guard.refused();
        return Err(SetupError::Security.into());
    }
    let mut lane = [0u8; SPACE_ID_LEN];
    lane.copy_from_slice(&frame[4..]);
    Ok(Named {
        stream,
        bounds,
        peer,
        lane,
        guard,
    })
}

/// Name the lane on an admitted outbound stream.
async fn write_name<S: AsyncWrite + Unpin>(
    stream: &mut S,
    lane: &[u8; SPACE_ID_LEN],
) -> Result<(), SyncLaneError> {
    let mut frame = [0u8; NAME_FRAME_LEN];
    frame[..4].copy_from_slice(&NAME_PREFIX);
    frame[4..].copy_from_slice(lane);
    stream.write_all(&frame).await.map_err(TransportError::Io)?;
    stream.flush().await.map_err(TransportError::Io)?;
    Ok(())
}

impl SyncLane {
    /// Secure an accepted session through Noise, proving `key`, and read the
    /// lane it names.
    pub(crate) async fn name_noise<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        key: &Ed25519Keypair,
        accepted: AcceptedSession<S>,
    ) -> Result<Named<S>, SyncLaneError> {
        let ingress = accepted.ingress;
        let bounds = self.limits_for(&ingress)?;
        let secured = self
            .gate
            .noise_responder(
                key,
                accepted.into_stream(),
                &self.noise_policy(None, &ingress),
            )
            .await?;
        read_name(secured, bounds).await
    }

    /// Admit an accepted session on the carrier's own proof and read the
    /// lane it names. Runs no handshake of its own.
    pub(crate) async fn name_native<S>(
        &self,
        accepted: AcceptedSession<S>,
    ) -> Result<Named<S>, SyncLaneError>
    where
        S: NativeSecured + AsyncRead + AsyncWrite + Unpin,
    {
        let bounds = self.limits_for(&accepted.ingress)?;
        let setup = self.setup_for(&accepted.ingress);
        let policy = ServiceSecurityPolicy::native(self.protocol.clone(), None, setup);
        let secured = self.gate.reserve(&policy)?.native(accepted.into_stream())?;
        read_name(secured, bounds).await
    }

    /// Dial through Noise, name `lane`, and return the admitted stream with
    /// the peer it authenticated and the session's context. `graph`, when
    /// given, names the graph before the handshake, on a carrier several
    /// graphs share.
    pub(crate) async fn open_space_noise<T: Transport>(
        &self,
        carrier: &T,
        server: PeerID,
        key: &Ed25519Keypair,
        expected: Option<PeerID>,
        graph: Option<&[u8; SPACE_ID_LEN]>,
        lane: &[u8; SPACE_ID_LEN],
    ) -> Result<Opened<T::Stream>, SyncLaneError> {
        let (mut stream, bounds, peer, context) = self
            .open_noise(carrier, server, key, expected, graph)
            .await?;
        write_name(&mut stream, lane).await?;
        Ok((stream, bounds, peer, context))
    }

    /// Dial a peer on the carrier's own proof, name `lane`, and return the
    /// admitted stream with the peer it authenticated and the session's
    /// context.
    pub(crate) async fn open_space_native<T>(
        &self,
        carrier: &T,
        server: PeerID,
        lane: &[u8; SPACE_ID_LEN],
    ) -> Result<Opened<T::Stream>, SyncLaneError>
    where
        T: Transport,
        T::Stream: NativeSecured,
    {
        let (mut stream, bounds, peer, context) = self.open_native(carrier, server).await?;
        write_name(&mut stream, lane).await?;
        Ok((stream, bounds, peer, context))
    }

    /// Serve an accepted space sync session through Noise, proving `key`.
    ///
    /// After the handshake the dialer names its space. `select` gets the
    /// authenticated peer and that space id, and returns the session to run,
    /// or `None` to refuse. A refusal and an unknown space look the same to
    /// the dialer.
    ///
    /// # Errors
    /// [`SyncLaneError::Refused`] when `select` returns `None`; otherwise as
    /// [`serve_noise`](Self::serve_noise).
    pub async fn serve_space<S, P>(
        &self,
        key: &Ed25519Keypair,
        accepted: AcceptedSession<S>,
        select: impl FnOnce(PeerID, [u8; SPACE_ID_LEN]) -> Option<P>,
    ) -> Result<StreamSyncOutcome, SyncLaneError>
    where
        S: AsyncRead + AsyncWrite + Unpin,
        P: StreamSession,
    {
        let named = self.name_noise(key, accepted).await?;
        let Some(session) = select(named.peer, named.lane) else {
            return Err(named.refuse());
        };
        let (stream, bounds) = named.admit()?;
        Ok(session.run(stream, bounds).await?)
    }

    /// Dial `server` on any [`Transport`], run Noise as `key`, require the
    /// responder to prove `expected`, name `space`, then sync.
    ///
    /// Pass the key the invitation names, so the space id goes only to a
    /// holder that proved it. `None` sends the space id to whoever answers,
    /// which is right only for a public space found by its announce.
    ///
    /// # Errors
    /// As [`dial_noise`](Self::dial_noise). A holder that refuses, or does
    /// not hold the space, closes the stream, which the session reports.
    pub async fn dial_space<T: Transport>(
        &self,
        carrier: &T,
        server: PeerID,
        key: &Ed25519Keypair,
        expected: Option<PeerID>,
        space: [u8; SPACE_ID_LEN],
        session: impl StreamSession,
    ) -> Result<StreamSyncOutcome, SyncLaneError> {
        let (stream, bounds, ..) = self
            .open_space_noise(carrier, server, key, expected, None, &space)
            .await?;
        Ok(session.run(stream, bounds).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_public_space_name_spells_its_id() {
        let alpn = public_space_alpn(&[0xab; SPACE_ID_LEN]);
        let text = String::from_utf8(alpn.as_bytes().to_vec()).unwrap();
        assert_eq!(text, format!("murm/space/v1/{}", "ab".repeat(32)));
    }
}
