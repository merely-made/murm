mod facts;
#[cfg(feature = "mux")]
mod listener;
mod payload;
mod stream;

#[cfg(test)]
mod tests;

use snow::{Builder, HandshakeState};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use zeroize::Zeroize;

use identity::Ed25519Keypair;

use crate::{Alpn, PeerID, TransportError};

pub use facts::{NOISE_PROFILE, NOISE_PROFILE_VERSION, NoiseHandshakeFacts, NoiseSessionFacts};
#[cfg(feature = "mux")]
pub use listener::NoiseListener;
pub use payload::ProofError;
#[cfg(feature = "mux")]
pub(crate) use stream::MAX_PLAINTEXT;
pub use stream::NoiseStream;

pub const NOISE_PARAMS: &str = "Noise_XX_25519_ChaChaPoly_SHA256";

fn backend(context: &str, error: impl std::fmt::Display) -> TransportError {
    TransportError::Backend(format!("noise: {context}: {error}"))
}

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

fn verify_payload(state: &HandshakeState, theirs: &[u8]) -> Result<PeerID, TransportError> {
    let remote_static = state
        .get_remote_static()
        .ok_or_else(|| backend("peer identity", "no static key after its message"))?;
    payload::verify(theirs, remote_static).map_err(|e| backend("peer identity", e))
}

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

    let handshake_hash: [u8; 32] = state
        .get_handshake_hash()
        .try_into()
        .map_err(|_| backend("handshake hash", "unexpected SHA-256 hash length"))?;
    let session = state
        .into_transport_mode()
        .map_err(|e| backend("transport mode", e))?;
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

pub async fn secure_initiator_with_facts<S>(
    identity: &Ed25519Keypair,
    inner: S,
    alpn: &Alpn,
) -> Result<(NoiseStream<S>, NoiseSessionFacts), TransportError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut stream, handshake) = handshake_with_facts(identity, inner, true).await?;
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
