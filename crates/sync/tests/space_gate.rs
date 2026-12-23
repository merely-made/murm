mod support;

use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

use identity::Ed25519Keypair;
use insigne::document::Role;
use insigne::document::device::DeviceDocument;
use insigne::document::persona::PersonaDocument;
use insigne::document::root::{RootRecord, SignedRoot};
use insigne::persona_uuid;
use murm_sync::sync_lane::{SyncLane, space_sync_alpn};
use murm_sync::{
    Directory, DocumentGate, DoorLimits, JoinedSpace, Offered, PeerList, Presented, SpaceGate,
    SpaceHost, SpacePeer, StreamSession, StreamSyncError, StreamSyncLimits, StreamSyncOutcome,
    SyncHooksList, SyncStatus,
};
use p2panda_core::{Hash, Operation, SigningKey, Topic};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use transport::directory::{DoorError, PersonaError};
use transport::memory::MemoryTransport;
use transport::security::SetupLimits;
use transport::{IrohTransport, PeerID, Transport};

use support::*;

const LANE: &[u8] = b"murm/test/space-gate/v1";
const CREATED: &str = "2026-12-08T00:00:00Z";
const LATER: &str = "2026-12-09T00:00:00Z";

const A: (&str, u8) = ("aaaaaaaaaaaaaaaa", 2);
const B: (&str, u8) = ("bbbbbbbbbbbbbbbb", 3);
const C: (&str, u8) = ("cccccccccccccccc", 4);
const D: (&str, u8) = ("dddddddddddddddd", 6);

const KEY_A: u8 = 11;
const KEY_B: u8 = 12;
const KEY_C: u8 = 13;
const KEY_D: u8 = 14;
const KEY_X: u8 = 15;
const KEY_S: u8 = 16;

fn public(seed: u8) -> [u8; 32] {
    key(seed).public_key().to_bytes()
}

fn signer(key: &Ed25519Keypair) -> impl FnOnce(&[u8; 64]) -> Result<[u8; 64], Infallible> + '_ {
    |hash_data| Ok(key.sign(hash_data).to_bytes())
}

fn text(object: serde_json::Map<String, serde_json::Value>) -> String {
    serde_json::Value::Object(object).to_string()
}

fn listing(master: u8, devices: &[(&str, u8)]) -> PersonaDocument {
    let mut document = PersonaDocument::new(public(master));
    for (tag, seed) in devices {
        document = document.with_device(tag, public(*seed)).unwrap();
    }
    document
}

fn offer(
    (master, devices, created): (u8, &[(&str, u8)], &str),
    (tag, document_key): (&str, u8),
    carrier: [u8; 32],
) -> Offered {
    let listing = listing(master, devices);
    let persona = persona_text(master, devices, created);
    let document = DeviceDocument::new(&listing, tag)
        .and_then(|document| document.with_key(Role::Carrier, "mesh", carrier))
        .unwrap();
    let device = text(document.sign(CREATED, signer(&key(document_key))).unwrap());
    Offered::Documents(Presented { persona, device })
}

const P_AB: (u8, &[(&str, u8)], &str) = (1, &[A, B], CREATED);
const Q_D: (u8, &[(&str, u8)], &str) = (5, &[D], CREATED);

fn persona_text(master: u8, devices: &[(&str, u8)], created: &str) -> String {
    text(listing(master, devices).sign(created, signer(&key(master))).unwrap())
}

fn gate(ours: Offered, masters: &'static [u8]) -> DocumentGate {
    let accepts = move |id: &murm_sync::Uuid, master: &[u8; 32]| {
        masters
            .iter()
            .any(|seed| *master == public(*seed) && *id == persona_uuid(&public(*seed)))
    };
    DocumentGate::new(Directory::new(), accepts, move || ours.clone())
}

fn accept(
    peer: &Peer,
) -> impl FnMut(Operation<()>) -> std::pin::Pin<Box<dyn Future<Output = bool> + Send>> + Send + 'static
{
    let processor = peer.processor.clone();
    move |operation| {
        let processor = processor.clone();
        Box::pin(async move {
            processor
                .process(&operation)
                .await
                .is_ok_and(|outcome| outcome.inserted())
        })
    }
}

struct End {
    peer: Peer,
    host: SpaceHost,
    dials: PeerList,
    space: Option<JoinedSpace<()>>,
}

impl End {
    async fn join(&mut self, gate: Option<Arc<dyn SpaceGate>>) {
        let (store, topic) = (self.peer.store.clone(), self.peer.topic);
        let hooks = SyncHooksList::<Topic>::new();
        let space = match gate {
            Some(gate) => {
                JoinedSpace::join_gated::<_, u64, _, _, _>(
                    &self.host,
                    &self.dials,
                    LANE,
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
                    LANE,
                    store,
                    topic,
                    accept(&self.peer),
                )
                .await
            },
        };
        self.space = Some(space.expect("join"));
    }

    fn space(&self) -> &JoinedSpace<()> {
        self.space.as_ref().expect("joined")
    }

    fn status(&self) -> SyncStatus {
        self.space().sync_status()
    }

    fn dial(&self, seed: u8) {
        self.dials.add(SpacePeer::new(id_of(&key(seed))));
    }

    fn redial(&self, seed: u8) {
        self.dials.remove(id_of(&key(seed)));
        self.dial(seed);
    }
}

struct World {
    ends: Vec<End>,
    ada: (SigningKey, Option<Hash>),
    bea: (SigningKey, Option<Hash>),
}

impl World {
    async fn ada_publishes(&mut self) {
        let (key, head) = &mut self.ada;
        let late = self.ends[0].peer.write(key, 3, *head).await;
        *head = Some(late.hash);
        self.ends[0].space().publish(late).unwrap();
    }
}

async fn world(seeds: &[u8]) -> World {
    let topic = Topic::random();
    let (ada, bea) = (SigningKey::generate(), SigningKey::generate());
    let ids: Vec<PeerID> = seeds.iter().map(|seed| id_of(&key(*seed))).collect();
    let mut ends = Vec::new();
    for (seed, carrier) in seeds.iter().zip(MemoryTransport::mesh(&ids)) {
        ends.push(End {
            peer: Peer::new(&topic, &[&ada, &bea]),
            host: SpaceHost::noise(Arc::new(carrier), key(*seed)),
            dials: PeerList::new(),
            space: None,
        });
    }
    let ada_head = ends[0].peer.author(&ada, 3).await;
    let mut bea_head = None;
    if let Some(second) = ends.get(1) {
        bea_head = second.peer.author(&bea, 2).await;
    }
    World {
        ends,
        ada: (ada, ada_head),
        bea: (bea, bea_head),
    }
}

async fn wait_until(what: &str, mut done: impl AsyncFnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while !done().await {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what} timed out"));
}

async fn counts(ends: &[&End]) -> Vec<usize> {
    let mut counts = Vec::new();
    for end in ends {
        counts.push(end.peer.count().await);
    }
    counts
}

async fn stays(ends: &[&End], expected: &[usize]) {
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(counts(ends).await, expected, "nothing crossed");
}

async fn pair_of_p(world: &mut World) -> (Arc<DocumentGate>, Arc<DocumentGate>) {
    let gate_a = Arc::new(gate(offer(P_AB, A, public(KEY_A)), &[1]));
    let gate_b = Arc::new(gate(offer(P_AB, B, public(KEY_B)), &[1]));
    world.ends[0].join(Some(gate_a.clone())).await;
    world.ends[1].join(Some(gate_b.clone())).await;
    world.ends[1].dial(KEY_A);
    (gate_a, gate_b)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_gated_ends_of_one_persona_converge_both_ways() {
    let mut world = world(&[KEY_A, KEY_B]).await;
    pair_of_p(&mut world).await;
    {
        let [a, b] = [&world.ends[0], &world.ends[1]];
        wait_until("catch-up", async || counts(&[a, b]).await == [5, 5]).await;
    }
    world.ada_publishes().await;
    let [a, b] = [&world.ends[0], &world.ends[1]];
    wait_until("A to B", async || b.peer.count().await == 6).await;
    let late = b.peer.write(&world.bea.0, 2, world.bea.1).await;
    b.space().publish(late).unwrap();
    wait_until("B to A", async || a.peer.count().await == 7).await;
    assert_eq!(a.status().refused_at_door, 0);
    assert_eq!(b.status().refused_at_door, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_persona_the_rule_does_not_accept_gets_no_session() {
    let mut world = world(&[KEY_D, KEY_B]).await;
    let gate_d = gate(offer(Q_D, D, public(KEY_D)), &[5]);
    let gate_b = gate(offer(P_AB, B, public(KEY_B)), &[1, 5]);
    world.ends[0].join(Some(Arc::new(gate_d))).await;
    world.ends[1].join(Some(Arc::new(gate_b))).await;
    world.ends[0].dial(KEY_B);
    world.ends[1].dial(KEY_D);
    let [d, b] = [&world.ends[0], &world.ends[1]];
    wait_until("both refusals", async || d.status().refused_at_door >= 2).await;
    stays(&[d, b], &[3, 2]).await;
    assert_eq!(b.status().refused_at_door, 0, "B admitted D; D shut it");
    assert_eq!(d.space().ops_received() + b.space().ops_received(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_gated_end_and_an_ungated_end_never_meet() {
    let mut world = world(&[KEY_A, KEY_B]).await;
    let gate_a = gate(offer(P_AB, A, public(KEY_A)), &[1]);
    world.ends[0].join(Some(Arc::new(gate_a))).await;
    world.ends[1].join(None).await;
    world.ends[0].dial(KEY_B);
    world.ends[1].dial(KEY_A);
    let [a, b] = [&world.ends[0], &world.ends[1]];
    stays(&[a, b], &[3, 2]).await;
    assert_eq!(a.status().refused_at_door, 0);
    assert_eq!(a.status().sync_rounds + b.status().sync_rounds, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn documents_that_do_not_list_the_proved_key_are_refused() {
    let mut world = world(&[KEY_A, KEY_X, KEY_B]).await;
    let gate_a = Arc::new(gate(offer(P_AB, A, public(KEY_A)), &[1]));
    let gate_x = gate(offer(P_AB, B, public(KEY_B)), &[1]);
    world.ends[0].join(Some(gate_a)).await;
    world.ends[1].join(Some(Arc::new(gate_x))).await;
    world.ends[1].dial(KEY_A);
    {
        let [a, x] = [&world.ends[0], &world.ends[1]];
        wait_until("X refused", async || a.status().refused_at_door >= 1).await;
        stays(&[a, x], &[3, 2]).await;
    }
    let gate_b = gate(offer(P_AB, B, public(KEY_B)), &[1]);
    world.ends[2].join(Some(Arc::new(gate_b))).await;
    world.ends[2].dial(KEY_A);
    let [a, x, b] = [&world.ends[0], &world.ends[1], &world.ends[2]];
    wait_until("B admitted", async || b.peer.count().await == 3).await;
    assert_eq!(counts(&[a, x]).await, [3, 2], "X still has nothing of A's");
}

async fn proof_world(gate_a: DocumentGate, proof: &[u8]) -> World {
    let mut world = world(&[KEY_A, KEY_B]).await;
    let gate_b = gate(Offered::Proof(proof.to_vec()), &[1]);
    world.ends[0].join(Some(Arc::new(gate_a))).await;
    world.ends[1].join(Some(Arc::new(gate_b))).await;
    world.ends[1].dial(KEY_A);
    world
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_proof_is_admitted_only_when_the_judge_accepts_it_for_the_proved_key() {
    let ours = || offer(P_AB, A, public(KEY_A));
    let judge = |peer: PeerID, bytes: &[u8]| peer == id_of(&key(KEY_B)) && bytes == b"pass";

    let world = proof_world(gate(ours(), &[1]).with_proof(judge), b"pass").await;
    let [a, b] = [&world.ends[0], &world.ends[1]];
    wait_until("admitted on the proof", async || counts(&[a, b]).await == [5, 5]).await;

    for (gate_a, proof) in [
        (gate(ours(), &[1]), &b"pass"[..]),
        (gate(ours(), &[1]).with_proof(judge), &b"fail"[..]),
    ] {
        let world = proof_world(gate_a, proof).await;
        let [a, b] = [&world.ends[0], &world.ends[1]];
        wait_until("proof refused", async || a.status().refused_at_door >= 1).await;
        stays(&[a, b], &[3, 2]).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_device_the_app_learns_is_dropped_is_closed_and_refused() {
    let mut world = world(&[KEY_A, KEY_B]).await;
    let (gate_a, _) = pair_of_p(&mut world).await;
    {
        let [a, b] = [&world.ends[0], &world.ends[1]];
        wait_until("catch-up", async || counts(&[a, b]).await == [5, 5]).await;
        assert!(gate_a.take_persona(&persona_text(1, &[A], LATER)).unwrap());
        a.space().rejudge();
        assert_eq!(a.status().closed_by_rejudge, 1);
    }
    world.ada_publishes().await;
    let [a, b] = [&world.ends[0], &world.ends[1]];
    b.redial(KEY_A);
    wait_until("B refused", async || a.status().refused_at_door >= 1).await;
    stays(&[a, b], &[6, 5]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_device_dropped_by_news_at_the_door_is_closed_and_refused() {
    let mut world = world(&[KEY_A, KEY_B, KEY_C]).await;
    pair_of_p(&mut world).await;
    {
        let [a, b] = [&world.ends[0], &world.ends[1]];
        wait_until("catch-up", async || counts(&[a, b]).await == [5, 5]).await;
    }
    let newer = offer((1, &[A, C], LATER), C, public(KEY_C));
    let gate_c = gate(newer, &[1]);
    world.ends[2].join(Some(Arc::new(gate_c))).await;
    world.ends[2].dial(KEY_A);
    {
        let [a, c] = [&world.ends[0], &world.ends[2]];
        wait_until("B closed", async || a.status().closed_by_rejudge == 1).await;
        wait_until("C caught up", async || c.peer.count().await == 5).await;
    }
    world.ada_publishes().await;
    let [a, b, c] = [&world.ends[0], &world.ends[1], &world.ends[2]];
    wait_until("A to C", async || c.peer.count().await == 6).await;

    b.redial(KEY_A);
    wait_until("B refused", async || a.status().refused_at_door >= 1).await;
    stays(&[a, b, c], &[6, 5, 6]).await;
}

struct Silent;

impl StreamSession for Silent {
    async fn run<St>(
        self,
        mut stream: St,
        _limits: StreamSyncLimits,
    ) -> Result<StreamSyncOutcome, StreamSyncError>
    where
        St: AsyncRead + AsyncWrite + Unpin,
    {
        let mut buffer = [0u8; 64];
        while matches!(stream.read(&mut buffer).await, Ok(1..)) {}
        Ok(StreamSyncOutcome::default())
    }
}

fn gated_key(lane: &[u8]) -> [u8; 32] {
    let ungated = p2panda_core::Hash::digest(lane);
    let mut input = b"murm/sync/gated-lane/v1".to_vec();
    input.push(0);
    input.extend_from_slice(ungated.as_bytes());
    *p2panda_core::Hash::digest(&input).as_bytes()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_end_that_offers_nothing_is_cut_at_the_wait() {
    let ids = [id_of(&key(KEY_A)), id_of(&key(KEY_S))];
    let [carrier_a, carrier_s]: [MemoryTransport; 2] =
        MemoryTransport::mesh(&ids).try_into().ok().unwrap();
    let wait = Duration::from_millis(300);
    let limits = DoorLimits {
        wait,
        ..DoorLimits::default()
    };
    let gate_a = gate(offer(P_AB, A, public(KEY_A)), &[1]).with_limits(limits);
    let peer = Peer::new(&Topic::random(), &[]);
    let mut a = End {
        peer,
        host: SpaceHost::noise(Arc::new(carrier_a), key(KEY_A)),
        dials: PeerList::new(),
        space: None,
    };
    a.join(Some(Arc::new(gate_a))).await;

    let lane = SyncLane::new(space_sync_alpn(), 4, SetupLimits::default());
    let started = Instant::now();
    let session_key = key(KEY_S);
    let name = gated_key(LANE);
    let dialing = lane.dial_space(&carrier_s, ids[0], &session_key, Some(ids[0]), name, Silent);
    tokio::time::timeout(Duration::from_secs(5), dialing)
        .await
        .expect("cut within the wait")
        .expect("named the lane");
    let held = started.elapsed();
    assert!(held >= wait - Duration::from_millis(50), "cut at {held:?}");
    assert!(held < Duration::from_secs(3), "held {held:?}");
    assert_eq!(a.status().refused_at_door, 1, "A cut it at its door");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_host_holds_only_so_many_sessions_at_its_doors() {
    const CAP: usize = 16;
    let ids = [id_of(&key(KEY_A)), id_of(&key(KEY_S))];
    let [carrier_a, carrier_s]: [MemoryTransport; 2] =
        MemoryTransport::mesh(&ids).try_into().ok().unwrap();
    let wait = Duration::from_millis(1500);
    let limits = DoorLimits {
        wait,
        ..DoorLimits::default()
    };
    let gate_a = gate(offer(P_AB, A, public(KEY_A)), &[1]).with_limits(limits);
    let mut a = End {
        peer: Peer::new(&Topic::random(), &[]),
        host: SpaceHost::noise(Arc::new(carrier_a), key(KEY_A)),
        dials: PeerList::new(),
        space: None,
    };
    a.join(Some(Arc::new(gate_a))).await;

    let lane = Arc::new(SyncLane::new(space_sync_alpn(), 4, SetupLimits::default()));
    let carrier_s = Arc::new(carrier_s);
    let silent = |lane: Arc<SyncLane>, carrier: Arc<MemoryTransport>| async move {
        let session_key = key(KEY_S);
        let name = gated_key(LANE);
        lane.dial_space(&*carrier, ids[0], &session_key, Some(ids[0]), name, Silent)
            .await
            .is_ok()
    };
    let mut standing = tokio::task::JoinSet::new();
    for _ in 0..CAP {
        standing.spawn(silent(Arc::clone(&lane), Arc::clone(&carrier_s)));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let started = Instant::now();
    let over = silent(Arc::clone(&lane), Arc::clone(&carrier_s));
    let _ = tokio::time::timeout(Duration::from_secs(5), over)
        .await
        .expect("answered");
    let held = started.elapsed();
    assert!(held < wait / 2, "turned away at once, held {held:?}");
    while let Some(named) = standing.join_next().await {
        assert!(named.expect("joined"), "one under the cap was named");
    }
    assert_eq!(a.status().refused_at_door, CAP as u64, "the doors it cut");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dialler_refused_at_the_door_backs_off() {
    let mut refused = Vec::new();
    let mut worlds = Vec::new();
    for ceiling in [None, Some(Duration::from_secs(5))] {
        let mut world = world(&[KEY_D, KEY_B]).await;
        let mut dialler = gate(offer(P_AB, B, public(KEY_B)), &[1, 5]);
        if let Some(ceiling) = ceiling {
            dialler = dialler.with_redial_ceiling(ceiling);
        }
        world.ends[0].join(Some(Arc::new(gate(offer(Q_D, D, public(KEY_D)), &[5])))).await;
        world.ends[1].join(Some(Arc::new(dialler))).await;
        world.ends[1].dial(KEY_D);
        worlds.push(world);
    }
    tokio::time::sleep(Duration::from_secs(18)).await;
    for world in &worlds {
        refused.push(world.ends[0].status().refused_at_door);
    }
    assert_eq!(refused[0], 2, "backing off: {refused:?}");
    assert!(refused[1] >= 3, "holding its pace: {refused:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_gated_ends_converge_over_loopback_iroh() {
    let mut carriers = Vec::new();
    for seed in [71u8, 72] {
        let builder = IrohTransport::builder_from_seed_ref(&[seed; 32]);
        let carrier = builder.loopback().alpns(vec![space_sync_alpn()]).bind();
        carriers.push(Arc::new(carrier.await.expect("bind iroh")));
    }
    let a_addr = carriers[0].endpoint_addr().await.unwrap();
    carriers[1].add_peer(a_addr).await.unwrap();
    let endpoint = |index: usize| carriers[index].local_peer_id().to_bytes();
    let gate_a = gate(offer(P_AB, A, endpoint(0)), &[1]);
    let gate_b = gate(offer(P_AB, B, endpoint(1)), &[1]);

    let topic = Topic::random();
    let (ada, bea) = (SigningKey::generate(), SigningKey::generate());
    let mut ends = Vec::new();
    for (carrier, gate) in carriers.iter().zip([gate_a, gate_b]) {
        let mut end = End {
            peer: Peer::new(&topic, &[&ada, &bea]),
            host: SpaceHost::native(Arc::clone(carrier)),
            dials: PeerList::new(),
            space: None,
        };
        end.join(Some(Arc::new(gate))).await;
        ends.push(end);
    }
    ends[0].peer.author(&ada, 3).await;
    ends[1].peer.author(&bea, 2).await;
    ends[1]
        .dials
        .add(SpacePeer::new(carriers[0].local_peer_id()));
    let [a, b] = [&ends[0], &ends[1]];
    wait_until("catch-up over iroh", async || counts(&[a, b]).await == [5, 5]).await;
    assert_eq!(a.status().refused_at_door + b.status().refused_at_door, 0);
}

const WORDS: u8 = 30;
const R_ONE: u8 = 31;
const R_TWO: u8 = 32;

fn under(root: u8, recorded: &str, devices: &[(&str, u8)]) -> PersonaDocument {
    let record = RootRecord::new(public(WORDS), public(root)).unwrap();
    let record = text(record.sign(recorded, signer(&key(WORDS))).unwrap());
    let mut document = PersonaDocument::under(&SignedRoot::parse(&record).unwrap());
    for (tag, seed) in devices {
        document = document.with_device(tag, public(*seed)).unwrap();
    }
    document
}

fn offer_under(document: &PersonaDocument, root: u8, created: &str, carrier: PeerID) -> Offered {
    let persona = text(document.sign(created, signer(&key(root))).unwrap());
    let device = DeviceDocument::new(document, A.0)
        .and_then(|device| device.with_key(Role::Carrier, "mesh", carrier.to_bytes()))
        .unwrap();
    let device = text(device.sign(CREATED, signer(&key(A.1))).unwrap());
    Offered::Documents(Presented { persona, device })
}

#[test]
fn a_persona_under_a_root_is_admitted_by_name_until_another_root_replaces_it() {
    let peer = PeerID::from_public_key(key(KEY_A).public_key());
    let door = gate(offer(P_AB, A, public(KEY_A)), &[WORDS]);
    let stolen = under(R_ONE, CREATED, &[A]);
    door.judge(peer, &offer_under(&stolen, R_ONE, CREATED, peer)).unwrap();
    assert!(door.stands(peer));

    let mut impostor = offer_under(&stolen, R_ONE, CREATED, peer);
    if let Offered::Documents(presented) = &mut impostor {
        presented.persona = presented.persona.replace(CREATED, LATER);
    }
    assert!(matches!(door.judge(peer, &impostor), Err(DoorError::Invalid(_))));

    let restored = under(R_TWO, LATER, &[]);
    let restored = text(restored.sign(LATER, signer(&key(R_TWO))).unwrap());
    assert!(door.take_persona(&restored).unwrap());
    assert!(!door.stands(peer));
    let again = offer_under(&stolen, R_ONE, "2036-01-01T00:00:00Z", peer);
    assert!(matches!(
        door.judge(peer, &again),
        Err(DoorError::Invalid(PersonaError::RootReplaced))
    ));
    assert!(!door.stands(peer));

    let paired = offer_under(&under(R_TWO, LATER, &[A]), R_TWO, "2026-12-10T00:00:00Z", peer);
    door.judge(peer, &paired).unwrap();
    assert!(door.stands(peer));
}
