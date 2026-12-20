use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use tokio::io::{DuplexStream, duplex};
use tokio::sync::{Mutex as TokioMutex, mpsc};

use crate::{AcceptedSession, Alpn, IngressContext, PeerID, Transport, TransportError};

const DUPLEX_BUF: usize = 64 * 1024;

struct PerAlpnChannel {
    tx: mpsc::UnboundedSender<Arrival>,
    rx: Arc<TokioMutex<mpsc::UnboundedReceiver<Arrival>>>,
}

type Arrival = (PeerID, DuplexStream);

pub const CARRIER_NAME: &str = "memory";
const ADDRESS_PREFIX: &str = "memory:";

impl Clone for PerAlpnChannel {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            rx: Arc::clone(&self.rx),
        }
    }
}

type ChannelMap = Arc<Mutex<HashMap<Alpn, PerAlpnChannel>>>;

fn get_or_create_channel(map: &ChannelMap, alpn: &Alpn) -> PerAlpnChannel {
    let mut guard = map.lock().unwrap();
    guard
        .entry(alpn.clone())
        .or_insert_with(|| {
            let (tx, rx) = mpsc::unbounded_channel();
            PerAlpnChannel {
                tx,
                rx: Arc::new(TokioMutex::new(rx)),
            }
        })
        .clone()
}

pub struct MemoryTransport {
    peer_id: PeerID,
    incoming: ChannelMap,
    routes: HashMap<PeerID, ChannelMap>,
    learned: Mutex<HashSet<PeerID>>,
}

impl MemoryTransport {
    pub fn pair(node_a: PeerID, node_b: PeerID) -> (MemoryTransport, MemoryTransport) {
        let a_incoming: ChannelMap = Arc::new(Mutex::new(HashMap::new()));
        let b_incoming: ChannelMap = Arc::new(Mutex::new(HashMap::new()));
        let a = Self::node(node_a, &a_incoming, [(node_b, Arc::clone(&b_incoming))]);
        let b = Self::node(node_b, &b_incoming, [(node_a, Arc::clone(&a_incoming))]);
        (a, b)
    }

    pub fn mesh(nodes: &[PeerID]) -> Vec<MemoryTransport> {
        let inboxes: Vec<ChannelMap> = nodes.iter().map(|_| ChannelMap::default()).collect();
        let others = |own: usize| {
            let all = nodes.iter().copied().zip(inboxes.iter().cloned());
            all.enumerate()
                .filter(move |(index, _)| *index != own)
                .map(|(_, route)| route)
        };
        let node = |(index, id): (usize, &PeerID)| Self::node(*id, &inboxes[index], others(index));
        nodes.iter().enumerate().map(node).collect()
    }

    fn node(
        peer_id: PeerID,
        incoming: &ChannelMap,
        routes: impl IntoIterator<Item = (PeerID, ChannelMap)>,
    ) -> Self {
        Self {
            peer_id,
            incoming: Arc::clone(incoming),
            routes: routes.into_iter().collect(),
            learned: Mutex::default(),
        }
    }

    pub fn address(&self) -> String {
        address_of(self.peer_id)
    }

    pub fn knows_address(&self, peer: PeerID) -> bool {
        self.learned.lock().unwrap().contains(&peer)
    }
}

fn address_of(peer: PeerID) -> String {
    let hex: String = peer.to_bytes().iter().map(|b| format!("{b:02x}")).collect();
    format!("{ADDRESS_PREFIX}{hex}")
}

impl Transport for MemoryTransport {
    fn carrier_context(&self) -> IngressContext {
        IngressContext::memory()
    }

    fn holds_route(&self, peer: PeerID) -> Option<bool> {
        Some(self.routes.contains_key(&peer))
    }

    type Stream = DuplexStream;

    fn local_peer_id(&self) -> PeerID {
        self.peer_id
    }

    async fn connect(&self, peer: PeerID, alpn: Alpn) -> Result<DuplexStream, TransportError> {
        let route = self.routes.get(&peer);
        let route = route.ok_or(TransportError::ConnectionRefused)?;
        let (peer_end, my_end) = duplex(DUPLEX_BUF);
        let channel = get_or_create_channel(route, &alpn);
        channel
            .tx
            .send((self.peer_id, peer_end))
            .map_err(|_| TransportError::Closed)?;
        Ok(my_end)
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
        if endpoint != address_of(peer) {
            return Err(TransportError::Backend(
                "the address names another peer".into(),
            ));
        }
        self.learned.lock().unwrap().insert(peer);
        Ok(true)
    }

    async fn connect_session(
        &self,
        peer: PeerID,
        alpn: Alpn,
    ) -> Result<crate::OutboundSession<DuplexStream>, TransportError> {
        let stream = self.connect(peer, alpn.clone()).await?;
        Ok(crate::OutboundSession::new(
            stream,
            alpn,
            Some(self.peer_id),
            None,
            IngressContext::memory(),
        ))
    }

    async fn accept(&self, alpn: Alpn) -> Result<AcceptedSession<DuplexStream>, TransportError> {
        let channel = get_or_create_channel(&self.incoming, &alpn);
        let mut rx = channel.rx.lock().await;
        let (from, stream) = rx.recv().await.ok_or(TransportError::Closed)?;
        Ok(AcceptedSession::new(
            stream,
            alpn,
            Some(from),
            IngressContext::memory(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use identity::{IdentityProvider, InMemoryProvider};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn alice_bob_ids() -> (PeerID, PeerID) {
        let a = PeerID::from_public_key(InMemoryProvider::from_seed([1; 32]).master_public_key());
        let b = PeerID::from_public_key(InMemoryProvider::from_seed([2; 32]).master_public_key());
        (a, b)
    }

    #[tokio::test]
    async fn pair_local_peer_ids_match_construction() {
        let (alice_id, bob_id) = alice_bob_ids();
        let (alice, bob) = MemoryTransport::pair(alice_id, bob_id);
        assert_eq!(alice.local_peer_id(), alice_id);
        assert_eq!(bob.local_peer_id(), bob_id);
    }

    #[tokio::test]
    async fn connect_then_accept_yields_paired_streams() {
        let (alice_id, bob_id) = alice_bob_ids();
        let (alice, bob) = MemoryTransport::pair(alice_id, bob_id);
        let alpn = Alpn::new("mere/test/v1");

        let connect_fut = alice.connect(bob_id, alpn.clone());
        let accept_fut = bob.accept(alpn);

        let (alice_res, bob_res) = tokio::join!(connect_fut, accept_fut);
        let _alice_stream = alice_res.expect("connect failed");
        let _bob_stream = bob_res.expect("accept failed");
    }

    #[tokio::test]
    async fn bytes_round_trip_through_paired_streams() {
        let (alice_id, bob_id) = alice_bob_ids();
        let (alice, bob) = MemoryTransport::pair(alice_id, bob_id);
        let alpn = Alpn::new("mere/test/v1");

        let connect_fut = alice.connect(bob_id, alpn.clone());
        let accept_fut = bob.accept(alpn);
        let (alice_res, bob_res) = tokio::join!(connect_fut, accept_fut);
        let mut alice_stream = alice_res.unwrap();
        let mut bob_stream = bob_res.unwrap().into_stream();

        let payload = b"hello over the memory transport";
        alice_stream.write_all(payload).await.unwrap();
        alice_stream.flush().await.unwrap();
        let mut buf = vec![0u8; payload.len()];
        bob_stream.read_exact(&mut buf).await.unwrap();
        assert_eq!(buf, payload);

        let reply = b"got it";
        bob_stream.write_all(reply).await.unwrap();
        bob_stream.flush().await.unwrap();
        let mut buf = vec![0u8; reply.len()];
        alice_stream.read_exact(&mut buf).await.unwrap();
        assert_eq!(buf, reply);
    }

    #[tokio::test]
    async fn connect_to_wrong_peer_is_refused() {
        let (alice_id, bob_id) = alice_bob_ids();
        let charlie_id =
            PeerID::from_public_key(InMemoryProvider::from_seed([3; 32]).master_public_key());
        let (alice, _bob) = MemoryTransport::pair(alice_id, bob_id);

        let result = alice.connect(charlie_id, Alpn::new("mere/test/v1")).await;
        assert!(matches!(result, Err(TransportError::ConnectionRefused)));
    }

    #[tokio::test]
    async fn different_alpns_route_independently() {
        let (alice_id, bob_id) = alice_bob_ids();
        let (alice, bob) = MemoryTransport::pair(alice_id, bob_id);

        let sync_alpn = Alpn::new("murm/sync/v1");
        let coop_alpn = Alpn::new("mere/coop/v1");

        let sync_pair = tokio::join!(
            alice.connect(bob_id, sync_alpn.clone()),
            bob.accept(sync_alpn.clone())
        );
        assert!(sync_pair.0.is_ok());
        assert!(sync_pair.1.is_ok());

        let coop_pair = tokio::join!(
            alice.connect(bob_id, coop_alpn.clone()),
            bob.accept(coop_alpn.clone())
        );
        assert!(coop_pair.0.is_ok());
        assert!(coop_pair.1.is_ok());
    }

    #[tokio::test]
    async fn multiple_concurrent_connects_on_same_alpn_each_get_their_stream() {
        let (alice_id, bob_id) = alice_bob_ids();
        let (alice, bob) = MemoryTransport::pair(alice_id, bob_id);
        let alpn = Alpn::new("mere/test/v1");

        let alpn_clone = alpn.clone();
        let connect_a = alice.connect(bob_id, alpn_clone.clone());
        let connect_b = alice.connect(bob_id, alpn_clone.clone());
        let connect_c = alice.connect(bob_id, alpn_clone);

        let accept_a = bob.accept(alpn.clone());
        let accept_b = bob.accept(alpn.clone());
        let accept_c = bob.accept(alpn);

        let ((ca, cb, cc), (aa, ab, ac)) = tokio::join!(
            async { tokio::join!(connect_a, connect_b, connect_c) },
            async { tokio::join!(accept_a, accept_b, accept_c) }
        );

        assert!(ca.is_ok() && cb.is_ok() && cc.is_ok());
        assert!(aa.is_ok() && ab.is_ok() && ac.is_ok());
    }
}
