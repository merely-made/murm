#![cfg(feature = "reticulum")]

mod support;

use std::sync::Arc;
use std::time::Duration;

use murm_sync::sync_lane::{SyncLane, space_sync_alpn};
use murm_sync::{GraphRadio, RadioEndpoint, RadioLeg, SpaceHost, SpaceHostError};
use p2panda_core::Topic;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use transport::retinue::destination::DestinationName;
use transport::retinue::endpoint::{Endpoint, PeerAnnounce};
use transport::retinue::identity::PrivateIdentity;
use transport::security::SetupLimits;
use transport::{
    NetworkStampPolicy, PeerID, ReticulumInterface, ReticulumTransport, Transport, TransportKind,
};

use support::radio::*;
use support::*;

const NAME_A: [u8; 32] = [0xa1; 32];
const NAME_B: [u8; 32] = [0xb2; 32];

const O: u8 = 1;
const DEV: (&str, u8) = ("dddddddddddddddd", 2);
const ADA: u8 = 5;
const ADA_DEVICE: (&str, u8) = ("aaaaaaaaaaaaaaaa", 6);
const BO: u8 = 7;
const BO_DEVICE: (&str, u8) = ("bbbbbbbbbbbbbbbb", 8);

const KEY_DEV_A: u8 = 21;
const KEY_DEV_B: u8 = 22;
const KEY_ADA: u8 = 25;
const KEY_BO: u8 = 27;

const LANE_A: &[u8] = b"murm/test/radio/a";
const LANE_B: &[u8] = b"murm/test/radio/b";

const RETICULUM: TransportKind = TransportKind::Reticulum;

fn dev_gate_a() -> Arc<murm_sync::DocumentGate> {
    gate(offer(O, DEV, "graph-a", KEY_DEV_A), &[O, ADA])
}

fn dev_hosts(alias: &murm_sync::SharedCarrier<ReticulumTransport>) -> (SpaceHost, SpaceHost) {
    let hosts = (
        on_alias(alias, NAME_A, KEY_DEV_A),
        on_alias(alias, NAME_B, KEY_DEV_B),
    );
    let again = SpaceHost::builder()
        .graph_name(NAME_A)
        .shared(alias, key(KEY_DEV_A))
        .build();
    assert_eq!(again.unwrap_err(), SpaceHostError::GraphNameTaken);
    let unnamed = SpaceHost::builder().shared(alias, key(KEY_DEV_A)).build();
    assert_eq!(unnamed.unwrap_err(), SpaceHostError::NoGraphName);
    hosts
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_graphs_share_one_carrier_and_each_admits_only_its_own_members() {
    let port = 47_931;
    let _hub = hub(port).await;
    let (alias_key, alias) = bind_alias(port).await;
    let alias_id = alias.carrier().local_peer_id();
    let (dev_a_id, dev_b_id) = (id_of(&key(KEY_DEV_A)), id_of(&key(KEY_DEV_B)));
    assert_eq!(alias_id, PeerID::from_public_key(alias_key.public_key()));
    assert!(alias_id != dev_a_id && alias_id != dev_b_id);
    let (dev_a_host, dev_b_host) = dev_hosts(&alias);
    assert_eq!(dev_a_host.local_peer_id(), dev_a_id);

    let (ada_t, bo_t) = (
        endpoint(&key(KEY_ADA), on(port)).await,
        endpoint(&key(KEY_BO), on(port)).await,
    );
    hears(&ada_t, alias_id).await;
    hears(&bo_t, alias_id).await;
    let (dev_a_peer, ada_peer, bo_at_a_peer) = graph_peers().await;
    let (dev_b_peer, bo_peer, _) = graph_peers().await;
    let dev_a = End::new(dev_a_peer, dev_a_host);
    let dev_b = End::new(dev_b_peer, dev_b_host);
    let ada = End::new(ada_peer, on_own(&ada_t, NAME_A, KEY_ADA));
    let bo = End::new(bo_peer, on_own(&bo_t, NAME_B, KEY_BO));
    let bo_at_a = End::new(bo_at_a_peer, on_own(&bo_t, NAME_A, KEY_BO));

    let bo_offer = || offer(BO, BO_DEVICE, "graph-b", KEY_BO);
    let spaces = [
        dev_a.join(LANE_A, Some(dev_gate_a())).await,
        dev_b
            .join(
                LANE_B,
                Some(gate(offer(O, DEV, "graph-b", KEY_DEV_B), &[O, BO])),
            )
            .await,
        ada.join(
            LANE_A,
            Some(gate(offer(ADA, ADA_DEVICE, "graph-a", KEY_ADA), &[O])),
        )
        .await,
        bo.join(LANE_B, Some(gate(bo_offer(), &[O]))).await,
        bo_at_a.join(LANE_A, Some(gate(bo_offer(), &[O]))).await,
    ];
    ada.dials.add(through(&alias, dev_a_id));
    bo.dials.add(through(&alias, dev_b_id));
    bo_at_a.dials.add(through(&alias, dev_a_id));

    wait_for(&[&dev_a.peer, &ada.peer], 5, "graph A over the alias").await;
    wait_for(&[&dev_b.peer, &bo.peer], 5, "graph B over the alias").await;
    wait_until("Bo refused at A's door", || {
        spaces[0].sync_status().refused_at_door >= 1
    })
    .await;
    assert_eq!(sessions(&spaces[0]), [(id_of(&key(KEY_ADA)), RETICULUM)]);
    assert_eq!(sessions(&spaces[1]), [(id_of(&key(KEY_BO)), RETICULUM)]);
    assert_eq!(sessions(&spaces[2]), [(dev_a_id, RETICULUM)]);
    assert_eq!(sessions(&spaces[3]), [(dev_b_id, RETICULUM)]);
    assert!(sessions(&spaces[4]).is_empty());
    assert_eq!(bo_at_a.peer.count().await, 0, "nothing of A reached Bo");
    assert_eq!(spaces[1].sync_status().refused_at_door, 0);
    for space in spaces {
        space.leave_and_wait().await.unwrap();
    }
}

async fn announces_heard(observer: &Endpoint) -> Vec<PeerAnnounce> {
    let mut heard = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            heard.push(observer.next_announcement().await.expect("announce"));
        }
    })
    .await;
    heard
}

fn assert_announces_name_no_graph(heard: &[PeerAnnounce], alias: &[u8; 32]) {
    let sync_name = DestinationName::new("murm", ["sync", "v1"]);
    let from_alias: Vec<_> = heard
        .iter()
        .filter(|announce| announce.identity.ed25519_bytes() == alias)
        .collect();
    assert!(from_alias.len() >= 2, "the alias announces: {heard:?}");
    for announce in from_alias {
        let expected = sync_name.destination_hash(&announce.identity);
        assert_eq!(announce.destination, expected);
        assert!(announce.app_data.is_empty());
    }
    for graph in [KEY_DEV_A, KEY_DEV_B].map(|seed| key(seed).public_key().to_bytes()) {
        assert!(heard.iter().all(|announce| {
            announce.identity.ed25519_bytes() != &graph
                && !announce.app_data.windows(32).any(|bytes| bytes == graph)
        }));
    }
}

async fn probe(carrier: &ReticulumTransport, alias: PeerID, first: &[u8]) -> Option<Vec<u8>> {
    let mut stream = carrier
        .connect(alias, space_sync_alpn())
        .await
        .expect("a link to the alias");
    stream.write_all(first).await.unwrap();
    stream.flush().await.unwrap();
    let mut read = Vec::new();
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        let mut buffer = [0u8; 256];
        while let Ok(n @ 1..) = stream.read(&mut buffer).await {
            read.extend_from_slice(&buffer[..n]);
        }
    })
    .await;
    ended.ok().map(|()| read)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_of_one_graph_is_shown_nothing_that_names_the_other() {
    let port = 47_932;
    let _hub = hub(port).await;
    let observer = Endpoint::new(PrivateIdentity::from_secret_bytes(&[0x0b; 64]));
    observer.set_network_stamp_policy(NetworkStampPolicy::rns_1_6_0());
    let hub_addr = format!("127.0.0.1:{port}").parse().unwrap();
    observer
        .attach_tcp_client(hub_addr)
        .await
        .expect("observer");
    let (alias_key, alias) = bind_alias(port).await;
    let (_, empty_alias) = bind_alias(port).await;
    let (alias_id, empty_id) = (
        alias.carrier().local_peer_id(),
        empty_alias.carrier().local_peer_id(),
    );
    let (dev_a_id, dev_b_id) = (id_of(&key(KEY_DEV_A)), id_of(&key(KEY_DEV_B)));
    let (dev_a_host, _dev_b_host) = dev_hosts(&alias);
    let heard = announces_heard(&observer).await;
    assert_announces_name_no_graph(&heard, &alias_key.public_key().to_bytes());

    let ada_t = endpoint(&key(KEY_ADA), on(port)).await;
    hears(&ada_t, alias_id).await;
    hears(&ada_t, empty_id).await;
    let nothing = [0x5a; 32];
    assert_eq!(probe(&ada_t, alias_id, &nothing).await, Some(Vec::new()));
    assert_eq!(probe(&ada_t, empty_id, &nothing).await, Some(Vec::new()));
    let lane = SyncLane::new(space_sync_alpn(), 1, SetupLimits::default());
    let stranger = Peer::new(&Topic::random(), &[]);
    let unnamed = lane
        .dial_noise(
            &*ada_t,
            alias_id,
            &key(KEY_ADA),
            dev_a_id,
            stranger.session(),
        )
        .await;
    assert!(unnamed.is_err(), "a dial that names no graph is refused");

    let (dev_a_peer, ada_peer, _) = graph_peers().await;
    let dev_a = End::new(dev_a_peer, dev_a_host);
    let ada = End::new(ada_peer, on_own(&ada_t, NAME_A, KEY_ADA));
    let ada_gate = gate(offer(ADA, ADA_DEVICE, "graph-a", KEY_ADA), &[O]);
    let spaces = [
        dev_a.join(LANE_A, Some(dev_gate_a())).await,
        ada.join(LANE_A, Some(Arc::clone(&ada_gate))).await,
    ];
    ada.dials.add(through(&alias, dev_a_id));
    wait_for(&[&dev_a.peer, &ada.peer], 5, "graph A").await;
    assert_eq!(sessions(&spaces[1]), [(dev_a_id, RETICULUM)]);
    ada_gate.with_directory(|directory| {
        assert!(directory.carrier(&dev_a_id.to_bytes()).is_ok());
        assert!(directory.carrier(&dev_b_id.to_bytes()).is_err());
    });
    for space in spaces {
        space.leave_and_wait().await.unwrap();
    }
}

async fn bind_three(
    alias: &murm_sync::SharedCarrier<ReticulumTransport>,
    own_port: u16,
) -> [RadioLeg; 3] {
    let graph_a = GraphRadio::new().interface(ReticulumInterface::TcpServer {
        bind: format!("127.0.0.1:{own_port}").parse().unwrap(),
    });
    let graph_b = GraphRadio::new();
    let graph_c = GraphRadio::new()
        .interface(on(own_port + 1))
        .endpoint(RadioEndpoint::SharedAlias);
    let chosen = [&graph_a, &graph_b, &graph_c].map(GraphRadio::chosen);
    let (own, shared) = (RadioEndpoint::Own, RadioEndpoint::SharedAlias);
    assert_eq!(chosen, [own, shared, shared]);
    let unbound = GraphRadio::new().bind(builder(&key(32)), None).await;
    assert!(unbound.is_err(), "set to an alias the device does not have");
    let mut legs = Vec::new();
    for (graph, seed) in [(graph_a, 31), (graph_b, 32), (graph_c, 33)] {
        legs.push(graph.bind(builder(&key(seed)), Some(alias)).await.unwrap());
    }
    legs.try_into().expect("three legs")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_setting_per_graph_picks_its_own_endpoint_or_the_shared_alias() {
    let (port, own_port) = (47_933, 47_934);
    let _hub = hub(port).await;
    let (_, alias) = bind_alias(port).await;
    let alias_id = alias.carrier().local_peer_id();
    let [leg_a, leg_b, leg_c] = bind_three(&alias, own_port).await;
    let (graph_a_id, graph_b_id) = (id_of(&key(31)), id_of(&key(32)));
    assert!(matches!(leg_a, RadioLeg::Own(_)));
    assert_eq!(leg_a.carrier().local_peer_id(), graph_a_id);
    assert_eq!(leg_b.endpoint(), RadioEndpoint::SharedAlias);
    assert_eq!(leg_b.carrier().local_peer_id(), alias_id);
    assert_eq!(leg_c.carrier().local_peer_id(), alias_id);

    let radio = |leg: &RadioLeg, name, seed| {
        let host = SpaceHost::builder().graph_name(name).radio(leg, key(seed));
        host.build().expect("a graph's host on its radio leg")
    };
    let (dev_a_peer, ada_peer, _) = graph_peers().await;
    let (dev_b_peer, bo_peer, _) = graph_peers().await;
    let ada_t = endpoint(&key(KEY_ADA), on(own_port)).await;
    let bo_t = endpoint(&key(KEY_BO), on(port)).await;
    let dev_a = End::new(dev_a_peer, radio(&leg_a, NAME_A, 31));
    let dev_b = End::new(dev_b_peer, radio(&leg_b, NAME_B, 32));
    let ada = End::new(ada_peer, on_own(&ada_t, NAME_A, KEY_ADA));
    let bo = End::new(bo_peer, on_own(&bo_t, NAME_B, KEY_BO));
    hears(&ada_t, graph_a_id).await;
    hears(&bo_t, alias_id).await;
    let spaces = [
        dev_a.join(LANE_A, None).await,
        ada.join(LANE_A, None).await,
        dev_b.join(LANE_B, None).await,
        bo.join(LANE_B, None).await,
    ];
    ada.dials.add(murm_sync::SpacePeer::new(graph_a_id));
    bo.dials.add(through(&alias, graph_b_id));
    wait_for(&[&dev_a.peer, &ada.peer], 5, "graph A on its own endpoint").await;
    wait_for(&[&dev_b.peer, &bo.peer], 5, "graph B on the alias").await;
    assert_eq!(sessions(&spaces[1]), [(graph_a_id, RETICULUM)]);
    assert_eq!(sessions(&spaces[3]), [(graph_b_id, RETICULUM)]);
    assert_eq!(ada_t.holds_route(alias_id), Some(false));
    assert_eq!(bo_t.holds_route(graph_a_id), Some(false));
    for space in spaces {
        space.leave_and_wait().await.unwrap();
    }
}
