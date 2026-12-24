#![cfg(feature = "reticulum")]

mod support;

use std::sync::Arc;
use std::time::Duration;

use murm_sync::sync_lane::space_sync_alpn;
use murm_sync::{JoinedSpace, PeerList, SpaceHost, SpacePeer, StreamSyncOverrides};
use p2panda_core::{Hash, SigningKey, Topic};
use transport::{IrohTransport, Transport};

use support::*;

const LANE: &[u8] = b"murm/test/space-limits/v1";
const OVER_A_MIB_ONCE_SENT: usize = 600_000;

struct Pair {
    ada: SigningKey,
    bea: SigningKey,
    peers: [Peer; 2],
    spaces: [JoinedSpace<()>; 2],
}

async fn pair(seeds: [u8; 2], limits: StreamSyncOverrides) -> Pair {
    let topic = Topic::random();
    let (ada, bea) = (SigningKey::generate(), SigningKey::generate());
    let mut carriers = Vec::new();
    for seed in seeds {
        carriers.push(Arc::new(
            IrohTransport::builder(&key(seed))
                .loopback()
                .alpns(vec![space_sync_alpn()])
                .bind()
                .await
                .expect("bind iroh"),
        ));
    }
    let there = carriers[1].endpoint_addr().await.unwrap();
    carriers[0].add_peer(there).await.unwrap();
    let to_there = PeerList::new();
    to_there.add(SpacePeer::new(carriers[1].local_peer_id()));
    let peers = [
        Peer::new(&topic, &[&ada, &bea]),
        Peer::new(&topic, &[&ada, &bea]),
    ];
    let mut spaces = Vec::new();
    for (index, source) in [to_there, PeerList::new()].iter().enumerate() {
        let host = SpaceHost::builder_with(limits)
            .native(Arc::clone(&carriers[index]))
            .build()
            .unwrap();
        let space = JoinedSpace::<()>::join::<_, u64, _, _>(
            &host,
            source,
            LANE,
            peers[index].store.clone(),
            topic,
            accept(&peers[index]),
        );
        spaces.push(space.await.expect("join"));
    }
    Pair {
        ada,
        bea,
        peers,
        spaces: spaces.try_into().ok().unwrap(),
    }
}

impl Pair {
    async fn publish(&self, seq: u32, back: Option<Hash>, body: &[u8]) -> Option<Hash> {
        let op = self.peers[0].write_body(&self.ada, (seq, back), body).await;
        self.spaces[0].publish(op.clone()).unwrap();
        Some(op.hash)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_operation_over_the_limit_stops_the_space_in_both_directions() {
    let pair = pair([171, 172], StreamSyncOverrides::default()).await;
    let first = pair.publish(0, None, b"small").await;
    wait_for(&[&pair.peers[1]], 1, "a small operation").await;
    let large = pair.publish(1, first, &[255; OVER_A_MIB_ONCE_SENT]).await;
    pair.publish(2, large, b"later").await;
    tokio::time::sleep(Duration::from_secs(15)).await;
    assert_eq!(pair.peers[1].count().await, 1);
    let back = pair.peers[1].write(&pair.bea, 0, None).await;
    pair.spaces[1].publish(back).unwrap();
    tokio::time::sleep(Duration::from_secs(15)).await;
    assert_eq!(pair.peers[0].count().await, 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_raised_limit_lets_the_same_operations_through() {
    let limits = StreamSyncOverrides {
        max_frame_bytes: Some(4 * 1024 * 1024),
        ..Default::default()
    };
    let pair = pair([173, 174], limits).await;
    let first = pair.publish(0, None, b"small").await;
    let large = pair.publish(1, first, &[255; OVER_A_MIB_ONCE_SENT]).await;
    pair.publish(2, large, b"later").await;
    wait_for(&[&pair.peers[1]], 3, "a large operation").await;
}
