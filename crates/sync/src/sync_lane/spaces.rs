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
//! the invitation names, as the first 32 bytes it sends.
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

use identity::Ed25519Keypair;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use transport::security::SetupError;
use transport::{AcceptedSession, Alpn, PeerID, Transport, TransportError};

use super::{SyncLane, SyncLaneError};
use crate::{StreamSession, StreamSyncOutcome};

/// The space sync protocol. Build the lane with [`space_sync_alpn`].
pub const SPACE_SYNC_PROTOCOL: &str = "murm/sync/v1";

/// Bytes the dialer sends to name its space.
const SPACE_ID_LEN: usize = 32;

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

impl SyncLane {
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
        let ingress = accepted.ingress;
        let bounds = self.limits_for(&ingress)?;
        let (mut stream, facts, guard) = self
            .gate
            .noise_responder(
                key,
                accepted.into_stream(),
                &self.noise_policy(None, &ingress),
            )
            .await?;
        let Some(peer) = facts.peer() else {
            guard.refused();
            return Err(SetupError::Security.into());
        };
        let mut space = [0u8; SPACE_ID_LEN];
        if let Err(error) = guard.run(stream.read_exact(&mut space)).await? {
            guard.refused();
            return Err(TransportError::Io(error).into());
        }
        let Some(session) = select(peer, space) else {
            guard.refused();
            return Err(SyncLaneError::Refused);
        };
        guard.admitted()?;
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
        let (mut stream, bounds) = self.open_noise(carrier, server, key, expected).await?;
        stream.write_all(&space).await.map_err(TransportError::Io)?;
        stream.flush().await.map_err(TransportError::Io)?;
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
