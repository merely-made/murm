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

pub const TICKET_PREFIX: &str = "mi2p1.";
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(240);

type Inbound = AcceptedSession<MuxStream>;

fn backend(context: &str, error: impl std::fmt::Display) -> TransportError {
    TransportError::Backend(format!("i2p: {context}: {error}"))
}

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
            .address()
            .map_err(|error| backend("address", error))?;
        Ok(format!(
            "{TICKET_PREFIX}{}.{}",
            to_hex(&self.local.to_bytes()),
            address.as_str()
        ))
    }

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
        Ok(OutboundSession::new(
            stream,
            alpn,
            Some(self.local),
            None,
            i2p_context(),
        ))
    }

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
