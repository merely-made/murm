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

pub const SPACE_SYNC_PROTOCOL: &str = "murm/sync/v1";

pub(crate) const SPACE_ID_LEN: usize = 32;

const NAME_PREFIX: [u8; 4] = (SPACE_ID_LEN as u32).to_be_bytes();
const NAME_FRAME_LEN: usize = 4 + SPACE_ID_LEN;

pub fn space_sync_alpn() -> Alpn {
    Alpn::new(SPACE_SYNC_PROTOCOL)
}

pub fn public_space_alpn(space: &[u8; SPACE_ID_LEN]) -> Alpn {
    let mut name = String::from("murm/space/v1/");
    for byte in space {
        name.push_str(&format!("{byte:02x}"));
    }
    Alpn::new(&name)
}

pub(crate) struct Named<S> {
    pub(crate) stream: PreparedStream<S>,
    pub(crate) bounds: StreamSyncLimits,
    pub(crate) peer: PeerID,
    pub(crate) lane: [u8; SPACE_ID_LEN],
    guard: SetupGuard,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Named<S> {
    pub(crate) fn within<'a, T>(
        &'a self,
        check: impl Future<Output = T> + 'a,
    ) -> impl Future<Output = Result<T, SyncLaneError>> + 'a {
        let guard = &self.guard;
        async move { Ok(guard.run(check).await?) }
    }

    pub(crate) fn admit(self) -> Result<(PreparedStream<S>, StreamSyncLimits), SyncLaneError> {
        self.guard.admitted()?;
        Ok((self.stream, self.bounds))
    }

    pub(crate) fn refuse(self) -> SyncLaneError {
        self.guard.refused();
        SyncLaneError::Refused
    }
}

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
