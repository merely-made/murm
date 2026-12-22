#![cfg(any(feature = "p2panda", feature = "reticulum"))]

use std::sync::Arc;
use std::time::Duration;

use muniment::MemoryBackend;
use murm_holder::{Agreement, Dial, HolderNode, push_content};
use murm_resolve::{Failure, Holder, HolderSession, LogAddress, ResolveError, Resolver};
use murm_sync::sync_lane::SyncLane;
use stickleback::edition::{EditionId, EditionWriter};
use transport::content::{ContentSource, HeldContent, SLICE_BYTES};
use transport::security::SetupLimits;
use transport::{Alpn, PeerID};

mod support;
use support::rounds::{pushed_then_acknowledged, target};
use support::*;

const GOOD: usize = 0;
const OLDER: usize = 1;
const RIVAL: usize = 2;
const LIAR: usize = 3;
const HOLDERS: usize = 4;
const MOST: u64 = 4 * 1024 * 1024;

type Held<'a> = &'a dyn Fn() -> HolderSession<MemoryBackend>;

trait Net {
    type End;
    async fn holder(&self, at: usize, log: &[u8; 32]) -> Self::End;
    fn peer(&self, end: &Self::End) -> PeerID;
    async fn serve_node(&self, at: usize, end: &Self::End, node: &HolderNode<MemoryBackend>);
    async fn serve_session(&self, at: usize, end: &Self::End, held: Held<'_>);
    async fn publisher(&self, end: &Self::End, log: &[u8; 32]) -> Box<dyn Dial>;
    async fn cold_reader(&self, ends: &[(usize, &Self::End)], log: &[u8; 32]) -> Resolver;
}

struct Lies(Vec<([u8; 32], Arc<HeldContent>)>);

impl ContentSource for Lies {
    fn content(&self, digest: &[u8; 32]) -> Option<Arc<HeldContent>> {
        let found = self.0.iter().find(|(named, _)| named == digest);
        found.map(|(_, held)| held.clone())
    }
}

fn pages(seed: u8) -> Arc<HeldContent> {
    let size = 2 * SLICE_BYTES as usize + 77;
    let bytes: Vec<u8> = (0..size).map(|at| (at % 251) as u8 ^ seed).collect();
    Arc::new(HeldContent::new(bytes))
}

async fn holding(publisher: &Publisher, editions: usize) -> Holder<MemoryBackend> {
    let holder = Holder::new(MemoryBackend::new());
    holder.hold(&publisher.editions[..editions]).await;
    holder
}

async fn the_gate(net: &impl Net) {
    let mut a = Publisher::new(0).await;
    let (first, second) = (pages(1), pages(2));
    a.publish_content(&first).await;
    a.publish_content(&second).await;
    let log = a.log();
    let address = LogAddress::new(log, "index.gmi");
    let mut ends = Vec::new();
    for at in 0..HOLDERS {
        ends.push(net.holder(at, &log).await);
    }

    let agreed = [Agreement {
        log,
        retention: forever(),
        hints: vec![],
    }];
    let disk = MemoryBackend::new();
    let b = HolderNode::new(disk.clone(), key(2), 4);
    b.settle(&agreed).await.unwrap();
    let publishing = async {
        let dialer = net.publisher(&ends[GOOD], &log).await;
        let to = target(id_of(&key(2)), net.peer(&ends[GOOD]));
        pushed_then_acknowledged(&b, &a, to, dialer.as_ref()).await;
        let rounds = push_content(&second, log, &[to], &[dialer.as_ref()]).await;
        assert!(rounds[0].result.is_ok(), "{rounds:?}");
    };
    tokio::select! {
        () = net.serve_node(GOOD, &ends[GOOD], &b) => unreachable!(),
        () = publishing => {},
    }
    drop(b);
    let b = HolderNode::new(disk, key(2), 4);
    assert_eq!(b.settle(&agreed).await.unwrap(), Vec::<[u8; 32]>::new());

    let older = holding(&a, 1).await;
    let mut rival = Publisher {
        writer: EditionWriter::new(a.signer.clone()),
        signer: a.signer.clone(),
        editions: vec![],
        store: Holder::new(MemoryBackend::new()),
    };
    for seed in [41, 42, 43] {
        rival.publish(seed).await;
    }
    let liar = holding(&a, 2).await;
    let mut changed = second.bytes().to_vec();
    changed[SLICE_BYTES as usize + 9] ^= 1;
    let lies: Arc<dyn ContentSource> = Arc::new(Lies(vec![(
        second.digest(),
        Arc::new(HeldContent::new(changed)),
    )]));
    let (true_head, true_editions) = (a.head().0, a.editions.clone());
    drop(a);

    let older = || older.session();
    let rival = || rival.store.session();
    let liar = || liar.session().with_content(lies.clone());
    let serving = async {
        tokio::join!(
            net.serve_node(GOOD, &ends[GOOD], &b),
            net.serve_session(OLDER, &ends[OLDER], &older),
            net.serve_session(RIVAL, &ends[RIVAL], &rival),
            net.serve_session(LIAR, &ends[LIAR], &liar),
        );
    };
    let reading = async {
        let from = |at: usize| (at, &ends[at]);

        let c = net.cold_reader(&[from(GOOD)], &log).await;
        let read = c.resolve(&address, &[]).await.unwrap();
        assert_eq!(read.chain.head().id.0, true_head);
        let digest = read.selected.body.content.digest();
        let bytes = c.content(log, digest, &[], MOST).await.unwrap();
        assert_eq!(bytes, second.bytes());

        let c = net.cold_reader(&[from(LIAR)], &log).await;
        let read = c.resolve(&address, &[]).await.unwrap();
        assert_eq!(read.chain.head().id.0, true_head);
        let refused = c.content(log, second.digest(), &[], MOST).await;
        assert!(matches!(refused, Err(ResolveError::NoContent { .. })));

        let c = net.cold_reader(&[from(OLDER)], &log).await;
        let old = c.resolve(&address, &[]).await.unwrap();
        assert_eq!(old.chain.head().seq_num, 0);
        let c = net.cold_reader(&[from(OLDER), from(GOOD)], &log).await;
        let c = c.exhaustive();
        let both = c.resolve(&address, &[]).await.unwrap();
        assert!(!both.diverged());
        assert_eq!(both.chain.head().id.0, true_head);
        assert_eq!(both.attempts.len(), 2);

        let c = net.cold_reader(&[from(RIVAL)], &log).await;
        let split = c.resolve_from(&address, &[], &true_editions).await.unwrap();
        assert!(split.chain.get(&EditionId(true_head)).is_none());
        let c = net.cold_reader(&[from(GOOD), from(RIVAL)], &log).await;
        let c = c.exhaustive();
        let read = c.resolve(&address, &[]).await.unwrap();
        assert!(read.diverged(), "{:?}", read.attempts);
    };
    tokio::select! {
        () = serving => unreachable!(),
        () = reading => {},
    }

    let c = net.cold_reader(&[(GOOD, &ends[GOOD])], &log).await;
    drop(ends);
    match c.resolve(&address, &[]).await {
        Err(ResolveError::Unresolved { attempts }) => assert!(
            attempts
                .iter()
                .all(|one| matches!(one.result, Err(Failure::Unreachable(_)))),
            "{attempts:?}"
        ),
        other => panic!("read from nobody: {other:?}"),
    }
}

fn lane_for(alpn: Alpn) -> SyncLane {
    SyncLane::new(alpn, 4, SetupLimits::default())
}

#[cfg(feature = "p2panda")]
mod iroh {
    use std::sync::Arc;

    use murm_holder::IrohDialer;
    use murm_resolve::{P2pandaAdapter, release_alpn};
    use murm_sync::IrohOverlay;
    use stickleback::edition::edition_topic;
    use transport::{IrohTransport, Transport};

    use super::*;

    struct Iroh;

    async fn overlay(seed: [u8; 32]) -> (Arc<IrohTransport>, IrohOverlay) {
        let carrier = IrohTransport::builder_from_seed_ref(&seed)
            .loopback()
            .alpns(vec![release_alpn()])
            .bind()
            .await
            .unwrap();
        let carrier = Arc::new(carrier);
        let overlay = IrohOverlay::builder().mount(carrier.clone()).await;
        (carrier, overlay.unwrap())
    }

    fn fresh() -> [u8; 32] {
        identity::UnassociatedKeypair::generate()
            .public_key()
            .to_bytes()
    }

    impl Net for Iroh {
        type End = IrohOverlay;

        async fn holder(&self, _: usize, _: &[u8; 32]) -> IrohOverlay {
            overlay(fresh()).await.1
        }

        fn peer(&self, end: &IrohOverlay) -> PeerID {
            end.local_peer_id()
        }

        async fn serve_node(&self, _: usize, end: &IrohOverlay, node: &HolderNode<MemoryBackend>) {
            loop {
                let accepted = end.accept(release_alpn()).await.unwrap();
                let lane = lane_for(release_alpn());
                let _ = lane.serve_native(accepted, |_| true, node.service()).await;
            }
        }

        async fn serve_session(&self, _: usize, end: &IrohOverlay, held: Held<'_>) {
            loop {
                let accepted = end.accept(release_alpn()).await.unwrap();
                let lane = lane_for(release_alpn());
                let _ = lane.serve_native(accepted, |_| true, held()).await;
            }
        }

        async fn publisher(&self, end: &IrohOverlay, _: &[u8; 32]) -> Box<dyn Dial> {
            let (carrier, mine) = overlay(fresh()).await;
            mine.add_peer(end.endpoint_addr().await.unwrap())
                .await
                .unwrap();
            Box::new(IrohDialer::new(carrier))
        }

        async fn cold_reader(&self, ends: &[(usize, &IrohOverlay)], log: &[u8; 32]) -> Resolver {
            let (_, mine) = overlay(fresh()).await;
            let topic = [*edition_topic(log).as_bytes()];
            for (_, end) in ends {
                let addr = end.endpoint_addr().await.unwrap();
                mine.add_peer(addr).await.unwrap();
                mine.set_topics(end.local_peer_id(), &topic).await.unwrap();
            }
            Resolver::new().with(P2pandaAdapter::new(mine))
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_mesh_acceptance_gate_passes_over_iroh() {
        tokio::time::timeout(Duration::from_secs(180), the_gate(&Iroh))
            .await
            .expect("the gate timed out");
    }
}

#[cfg(feature = "reticulum")]
mod reticulum {
    use murm_holder::TransportDialer;
    use murm_resolve::{key_alpn, reticulum_adapter};
    use transport::{
        NetworkStampPolicy, ReticulumInterface, ReticulumTransport, StampCost, Transport,
    };

    use super::*;

    struct Reticulum;

    fn stamps() -> NetworkStampPolicy {
        NetworkStampPolicy {
            enforce: true,
            destination_cost: StampCost::from_integer(8),
            destination_value: StampCost::from_integer(8),
            ..Default::default()
        }
    }

    fn port(at: usize) -> std::net::SocketAddr {
        ([127, 0, 0, 1], 47_880 + at as u16).into()
    }

    async fn client(ports: &[usize], log: &[u8; 32]) -> ReticulumTransport {
        let carrier = identity::Ed25519Keypair::generate();
        let interfaces = ports
            .iter()
            .map(|at| ReticulumInterface::TcpClient { addr: port(*at) });
        ReticulumTransport::builder(&carrier)
            .network_stamps(stamps())
            .watch_alpns(vec![key_alpn(log)])
            .interfaces(interfaces.collect())
            .announce_interval(Duration::from_millis(500))
            .connect_timeout(Duration::from_secs(10))
            .bind()
            .await
            .unwrap()
    }

    async fn heard(client: &ReticulumTransport, log: &[u8; 32], count: usize) {
        while client.announced_peers(&key_alpn(log)).len() < count {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    impl Net for Reticulum {
        type End = (ReticulumTransport, Alpn);

        async fn holder(&self, at: usize, log: &[u8; 32]) -> Self::End {
            let carrier = identity::Ed25519Keypair::generate();
            let bound = ReticulumTransport::builder(&carrier)
                .network_stamps(stamps())
                .alpns(vec![key_alpn(log)])
                .interfaces(vec![ReticulumInterface::TcpServer { bind: port(at) }])
                .announce_interval(Duration::from_millis(500))
                .bind()
                .await
                .unwrap();
            (bound, key_alpn(log))
        }

        fn peer(&self, end: &Self::End) -> PeerID {
            end.0.local_peer_id()
        }

        async fn serve_node(&self, _: usize, end: &Self::End, node: &HolderNode<MemoryBackend>) {
            loop {
                let accepted = end.0.accept(end.1.clone()).await.unwrap();
                let _ = lane_for(end.1.clone())
                    .serve_noise_accepted(&key(2), accepted, |_| true, node.service())
                    .await;
            }
        }

        async fn serve_session(&self, at: usize, end: &Self::End, held: Held<'_>) {
            loop {
                let accepted = end.0.accept(end.1.clone()).await.unwrap();
                let _ = lane_for(end.1.clone())
                    .serve_noise_accepted(&key(10 + at as u8), accepted, |_| true, held())
                    .await;
            }
        }

        async fn publisher(&self, _: &Self::End, log: &[u8; 32]) -> Box<dyn Dial> {
            let mine = client(&[GOOD], log).await;
            heard(&mine, log, 1).await;
            Box::new(TransportDialer::new("reticulum", mine, key(93)).per_key_alpn())
        }

        async fn cold_reader(&self, ends: &[(usize, &Self::End)], log: &[u8; 32]) -> Resolver {
            let ports: Vec<_> = ends.iter().map(|(at, _)| *at).collect();
            let mine = client(&ports, log).await;
            heard(&mine, log, ports.len()).await;
            Resolver::new().with(reticulum_adapter(mine, key(94)))
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_mesh_acceptance_gate_passes_over_reticulum() {
        tokio::time::timeout(Duration::from_secs(300), the_gate(&Reticulum))
            .await
            .expect("the gate timed out");
    }
}
