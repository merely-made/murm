use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use identity::{Ed25519Keypair, UnassociatedKeypair};
use insigne::document::Role;
use insigne::document::device::DeviceDocument;
use insigne::document::persona::PersonaDocument;
use insigne::persona_uuid;
use murm_sync::sync_lane::space_sync_alpn;
use murm_sync::{
    Directory, DocumentGate, JoinedSpace, Offered, PeerList, Presented, SharedCarrier, SpaceHost,
    SpacePeer, SyncHooksList,
};
use p2panda_core::{SigningKey, Topic};
use transport::retinue::endpoint::Endpoint;
use transport::retinue::identity::PrivateIdentity;
use transport::{
    NetworkStampPolicy, PeerID, ReticulumInterface, ReticulumTransport, Transport, TransportKind,
};

use super::{Peer, accept, key};

const CREATED: &str = "2026-12-10T00:00:00Z";

fn public(seed: u8) -> [u8; 32] {
    key(seed).public_key().to_bytes()
}

fn signer(key: &Ed25519Keypair) -> impl FnOnce(&[u8; 64]) -> Result<[u8; 64], Infallible> + '_ {
    |hash_data| Ok(key.sign(hash_data).to_bytes())
}

fn text(object: serde_json::Map<String, serde_json::Value>) -> String {
    serde_json::Value::Object(object).to_string()
}

pub fn offer(master: u8, (tag, document_key): (&str, u8), label: &str, carrier: u8) -> Offered {
    let listing = PersonaDocument::new(public(master))
        .with_device(tag, public(document_key))
        .unwrap();
    let persona = text(listing.sign(CREATED, signer(&key(master))).unwrap());
    let device = DeviceDocument::new(&listing, tag)
        .and_then(|document| document.with_key(Role::Carrier, label, public(carrier)))
        .unwrap();
    let device = text(device.sign(CREATED, signer(&key(document_key))).unwrap());
    Offered::Documents(Presented { persona, device })
}

pub fn gate(ours: Offered, masters: &'static [u8]) -> Arc<DocumentGate> {
    let accepts = move |id: &murm_sync::Uuid, master: &[u8; 32]| {
        masters
            .iter()
            .any(|seed| *master == public(*seed) && *id == persona_uuid(&public(*seed)))
    };
    Arc::new(DocumentGate::new(Directory::new(), accepts, move || {
        ours.clone()
    }))
}

pub async fn hub(port: u16) -> Endpoint {
    let hub = Endpoint::new(PrivateIdentity::from_secret_bytes(&[port as u8; 64]));
    hub.set_network_stamp_policy(NetworkStampPolicy::rns_1_6_0());
    hub.enable_routing();
    hub.listen_tcp(format!("127.0.0.1:{port}").parse().unwrap())
        .await
        .expect("hub listens");
    hub
}

pub fn on(port: u16) -> ReticulumInterface {
    ReticulumInterface::TcpClient {
        addr: format!("127.0.0.1:{port}").parse().unwrap(),
    }
}

pub fn builder(key: &Ed25519Keypair) -> transport::ReticulumTransportBuilder<'_> {
    ReticulumTransport::builder(key)
        .network_stamps(NetworkStampPolicy::rns_1_6_0())
        .announce_interval(Duration::from_secs(1))
}

pub async fn endpoint(
    key: &Ed25519Keypair,
    interface: ReticulumInterface,
) -> Arc<ReticulumTransport> {
    let bound = builder(key)
        .alpns(vec![space_sync_alpn()])
        .interfaces(vec![interface])
        .bind()
        .await
        .expect("bind reticulum");
    Arc::new(bound)
}

pub async fn bind_alias(port: u16) -> (UnassociatedKeypair, SharedCarrier<ReticulumTransport>) {
    let alias = UnassociatedKeypair::generate();
    let carrier = ReticulumTransport::builder_for(&alias)
        .network_stamps(NetworkStampPolicy::rns_1_6_0())
        .alpns(vec![space_sync_alpn()])
        .interfaces(vec![on(port)])
        .announce_interval(Duration::from_secs(1))
        .bind()
        .await
        .expect("bind the alias");
    (alias, SharedCarrier::new(Arc::new(carrier)))
}

pub fn on_alias(alias: &SharedCarrier<ReticulumTransport>, name: [u8; 32], seed: u8) -> SpaceHost {
    SpaceHost::builder()
        .graph_name(name)
        .shared(alias, key(seed))
        .build()
        .expect("a graph on the alias")
}

pub fn on_own(carrier: &Arc<ReticulumTransport>, name: [u8; 32], seed: u8) -> SpaceHost {
    SpaceHost::builder()
        .graph_name(name)
        .noise(Arc::clone(carrier), key(seed))
        .build()
        .expect("a graph on its own endpoint")
}

pub fn through(alias: &SharedCarrier<ReticulumTransport>, graph_key: PeerID) -> SpacePeer {
    SpacePeer {
        carrier: alias.carrier().local_peer_id(),
        key: Some(graph_key),
    }
}

pub async fn hears(carrier: &ReticulumTransport, peer: PeerID) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while carrier.holds_route(peer) != Some(true) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("an announce names the peer");
}

pub struct End {
    pub peer: Peer,
    pub host: SpaceHost,
    pub dials: PeerList,
}

impl End {
    pub fn new(peer: Peer, host: SpaceHost) -> Self {
        Self {
            peer,
            host,
            dials: PeerList::new(),
        }
    }

    pub async fn join(&self, lane: &[u8], gate: Option<Arc<DocumentGate>>) -> JoinedSpace<()> {
        let (store, topic) = (self.peer.store.clone(), self.peer.topic);
        let hooks = SyncHooksList::<Topic>::new();
        let joined = match gate {
            Some(gate) => {
                JoinedSpace::join_gated::<_, u64, _, _, _>(
                    &self.host,
                    &self.dials,
                    lane,
                    store,
                    topic,
                    accept(&self.peer),
                    hooks,
                    gate,
                )
                .await
            },
            None => {
                JoinedSpace::join::<_, u64, _, _>(
                    &self.host,
                    &self.dials,
                    lane,
                    store,
                    topic,
                    accept(&self.peer),
                )
                .await
            },
        };
        joined.expect("join")
    }
}

pub async fn graph_peers() -> (Peer, Peer, Peer) {
    let topic = Topic::random();
    let (ada, bea) = (SigningKey::generate(), SigningKey::generate());
    let [left, right, third] = [(); 3].map(|()| Peer::new(&topic, &[&ada, &bea]));
    left.author(&ada, 3).await;
    right.author(&bea, 2).await;
    (left, right, third)
}

pub fn sessions(space: &JoinedSpace<()>) -> Vec<(PeerID, TransportKind)> {
    space
        .sessions()
        .into_iter()
        .map(|(peer, context)| (peer, context.transport))
        .collect()
}

pub async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(90), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what} timed out"));
}
