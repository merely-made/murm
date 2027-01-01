use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::Duration;

use identity::{CarrierKeypair, Ed25519Keypair};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, timeout};
use zeroize::Zeroize;

use crate::mux::{Mux, MuxStream, Queues, Turns, queues};
use crate::security::{SetupLimits, SetupStats};
use crate::{
    AcceptedSession, Alpn, IngressContext, OutboundSession, PeerID, RateClass, Resolution,
    Transport, TransportError,
};

pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(240);
const FIRST_ACCEPT_WAIT: Duration = Duration::from_millis(100);
const MAX_ACCEPT_WAIT: Duration = Duration::from_secs(5);

type Inbound = AcceptedSession<MuxStream>;

fn backend<S: HiddenSession>(context: &str, error: impl std::fmt::Display) -> TransportError {
    TransportError::Backend(format!("{}: {context}: {error}", S::CARRIER))
}

pub trait HiddenSession: Clone + Send + Sync + 'static {
    type Address: Clone + Send + Sync + 'static;
    type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static;
    type Error: std::fmt::Display + Send;

    const CARRIER: &'static str;
    const TICKET_PREFIX: &'static str;

    fn publishes(&self) -> bool;
    fn is_alive(&self) -> bool;
    /// Whether `answer` can still succeed after it has returned an error.
    fn answers_again(&self) -> bool {
        self.is_alive()
    }
    fn local_address(&self) -> Result<String, Self::Error>;
    fn parse_address(text: &str) -> Option<Self::Address>;
    fn dial(
        &self,
        address: &Self::Address,
    ) -> impl Future<Output = Result<Self::Stream, Self::Error>> + Send;
    fn answer(&self) -> impl Future<Output = Result<Self::Stream, Self::Error>> + Send;
}

pub struct HiddenTransport<S: HiddenSession> {
    session: S,
    local: PeerID,
    peers: StdMutex<HashMap<PeerID, S::Address>>,
    queues: Queues,
    mux: Arc<Mux>,
    turns: Turns<PeerID>,
    connect_timeout: Duration,
    acceptor: Option<JoinHandle<()>>,
    accepting: watch::Receiver<()>,
}

impl<S: HiddenSession> HiddenTransport<S> {
    pub fn new(session: S, key: &impl CarrierKeypair, alpns: Vec<Alpn>) -> Self {
        let mut seed = key.keypair().to_seed();
        let identity = Arc::new(Ed25519Keypair::from_seed(seed));
        seed.zeroize();
        let alpns = if session.publishes() {
            alpns
        } else {
            Vec::new()
        };
        let serving = !alpns.is_empty();
        let (inbound, queues) = queues(alpns, hidden_context());
        let limits = SetupLimits {
            timeout: HANDSHAKE_TIMEOUT,
            ..SetupLimits::default()
        };
        let mux = Mux::new(identity, inbound, Some(RateClass::Constrained), limits);
        let (running, accepting) = watch::channel(());
        let acceptor = serving
            .then(|| tokio::spawn(accept_loop(session.clone(), Arc::downgrade(&mux), running)));
        Self {
            session,
            local: mux.local_peer_id(),
            peers: StdMutex::new(HashMap::new()),
            queues,
            mux,
            turns: Turns::new(),
            connect_timeout: CONNECT_TIMEOUT,
            acceptor,
            accepting,
        }
    }

    #[must_use]
    pub fn with_setup(self, max_pending: usize, limits: SetupLimits) -> Self {
        self.mux.set_setup(max_pending, limits);
        self
    }

    pub fn accept_setup_stats(&self) -> SetupStats {
        self.mux.accept_stats()
    }

    pub fn dial_setup_stats(&self) -> SetupStats {
        self.mux.dial_stats()
    }

    pub fn with_connect_timeout(mut self, connect_timeout: Duration) -> Self {
        self.connect_timeout = connect_timeout;
        self
    }

    pub fn ticket(&self) -> Result<String, TransportError> {
        let address = self
            .session
            .local_address()
            .map_err(|error| backend::<S>("address", error))?;
        Ok(format!(
            "{}{}.{address}",
            S::TICKET_PREFIX,
            to_hex(&self.local.to_bytes())
        ))
    }

    pub fn add_peer_ticket(&self, ticket: &str) -> Result<PeerID, TransportError> {
        let (peer, address) = parse_ticket::<S>(ticket)?;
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
            .ok_or_else(|| backend::<S>("connect", "no destination is known for this peer"))?;
        let asked = Instant::now();
        let stream = timeout(self.connect_timeout, async {
            loop {
                match self.session.dial(&address).await {
                    Ok(stream) => return Ok(stream),
                    Err(error) if !self.session.is_alive() => return Err(error),
                    Err(_) => sleep(Duration::from_secs(2)).await,
                }
            }
        })
        .await
        .map_err(|_| backend::<S>("connect", "the destination stayed unreachable"))?
        .map_err(|error| backend::<S>("connect", error))?;
        tracing::debug!(carrier = S::CARRIER, after = ?asked.elapsed(), "outbound stream opened");
        let opened = Instant::now();
        let handle = self
            .mux
            .dial(std::future::ready(Ok(stream)), Some(peer))
            .await
            .inspect_err(|error| {
                tracing::debug!(%error, after = ?opened.elapsed(), "outbound Noise setup failed");
            })?;
        self.mux.stream(&handle, alpn).await
    }
}

impl<S: HiddenSession> Drop for HiddenTransport<S> {
    fn drop(&mut self) {
        if let Some(acceptor) = self.acceptor.take() {
            acceptor.abort();
        }
    }
}

pub fn parse_ticket<S: HiddenSession>(
    ticket: &str,
) -> Result<(PeerID, S::Address), TransportError> {
    let invalid = || backend::<S>("ticket", "not a peer ticket for this carrier");
    let (peer, address) = ticket
        .strip_prefix(S::TICKET_PREFIX)
        .and_then(|rest| rest.split_once('.'))
        .ok_or_else(invalid)?;
    let bytes = from_hex(peer).ok_or_else(invalid)?;
    let peer = PeerID::from_bytes(&bytes).map_err(|_| invalid())?;
    let address = S::parse_address(address).ok_or_else(invalid)?;
    Ok((peer, address))
}

pub(crate) fn hidden_context() -> IngressContext {
    IngressContext::noise()
        .with_rate(RateClass::Constrained)
        .with_resolution(Resolution::Hidden)
}

pub(crate) fn to_hex(bytes: &[u8]) -> String {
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

/// `_running` drops when the loop ends, which ends every waiting `accept` with an error.
async fn accept_loop<S: HiddenSession>(session: S, mux: Weak<Mux>, _running: watch::Sender<()>) {
    let mut wait = FIRST_ACCEPT_WAIT;
    while mux.strong_count() > 0 {
        let asked = Instant::now();
        let error = match session.answer().await {
            Ok(stream) => {
                tracing::debug!(
                    carrier = S::CARRIER,
                    waited = ?asked.elapsed(),
                    "inbound stream accepted"
                );
                if !Mux::admit(&mux, stream) {
                    return;
                }
                wait = FIRST_ACCEPT_WAIT;
                continue;
            },
            Err(error) => error,
        };
        if !session.answers_again() {
            tracing::debug!(carrier = S::CARRIER, %error, "accepting ended with its session");
            return;
        }
        if asked.elapsed() > MAX_ACCEPT_WAIT {
            wait = FIRST_ACCEPT_WAIT;
        }
        if wait == FIRST_ACCEPT_WAIT {
            tracing::warn!(carrier = S::CARRIER, %error, "an accept failed, accepting again");
        } else {
            tracing::debug!(carrier = S::CARRIER, %error, ?wait, "an accept failed again");
        }
        sleep(wait).await;
        wait = (wait * 2).min(MAX_ACCEPT_WAIT);
    }
}

#[cfg(test)]
#[path = "hidden_transport_tests.rs"]
mod tests;

impl<S: HiddenSession> Transport for HiddenTransport<S> {
    fn carrier_context(&self) -> IngressContext {
        hidden_context()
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
        Ok(OutboundSession::new(
            stream,
            alpn,
            Some(self.local),
            None,
            hidden_context(),
        ))
    }

    async fn learn_address(
        &self,
        peer: PeerID,
        carrier: &str,
        endpoint: &str,
    ) -> Result<bool, TransportError> {
        if carrier != S::CARRIER {
            return Ok(false);
        }
        if parse_ticket::<S>(endpoint)?.0 != peer {
            return Err(backend::<S>("address", "the address names another peer"));
        }
        self.add_peer_ticket(endpoint)?;
        Ok(true)
    }

    async fn accept(&self, alpn: Alpn) -> Result<Inbound, TransportError> {
        let mut accepting = self.accepting.clone();
        tokio::select! {
            biased;
            accepted = self.queues.accept(&alpn) => accepted,
            _ = accepting.changed() => Err(TransportError::Closed),
        }
    }
}
