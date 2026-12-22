use std::time::Duration;

use identity::Ed25519Keypair;
use muniment::MemoryBackend;
use murm_holder::{
    Ack, AckError, AckSink, CarrierClass, DialError, HolderError, HolderNode, HolderTarget,
    NoiseTcpDialer, Planned, Pool, PoolId, PoolRoute, PoolSetting, Reach, Replication,
    ReplicationStatus, Resolution, Retention, RoundError, TransportDialer, request_acks,
};
use murm_resolve::{
    Hint, Holder, LogAddress, NoiseTcpAdapter, Resolver, TransportAdapter, release_alpn,
};
use stickleback::edition::EditionWriter;
use transport::memory::MemoryTransport;
use transport::{IngressContext, Transport};

mod support;
use support::*;

async fn publisher_serves(
    publisher: &Publisher,
    transport: &MemoryTransport,
    noise: Ed25519Keypair,
) {
    let served = async {
        let accepted = transport.accept(release_alpn()).await.unwrap();
        lane()
            .serve_noise_accepted(&noise, accepted, |_| true, publisher.store.session())
            .await
    };
    let _ = tokio::time::timeout(Duration::from_secs(10), served).await;
}

async fn holder_serves(
    node: &HolderNode<MemoryBackend>,
    transport: &MemoryTransport,
    noise: Ed25519Keypair,
) {
    let served = async {
        let accepted = transport.accept(release_alpn()).await.unwrap();
        lane()
            .serve_noise_accepted(&noise, accepted, |_| true, node.service())
            .await
    };
    let _ = tokio::time::timeout(Duration::from_secs(10), served).await;
}

async fn pull_memory(
    node: &HolderNode<MemoryBackend>,
    publisher: &Publisher,
) -> Result<murm_holder::Acquired, HolderError> {
    let (holder_t, publisher_t) = MemoryTransport::pair(id_of(&key(101)), id_of(&key(102)));
    let resolver = Resolver::new().with(
        TransportAdapter::new("memory", holder_t, key(103))
            .with_peers(vec![publisher_t.local_peer_id()]),
    );
    let (acquired, ()) = tokio::join!(
        node.acquire(&resolver, publisher.log(), &[]),
        publisher_serves(publisher, &publisher_t, key(104))
    );
    acquired
}

async fn ask_memory(
    node: &HolderNode<MemoryBackend>,
    replication: &mut Replication,
    holder_seed: u8,
) -> Vec<murm_holder::Round> {
    let (publisher_t, holder_t) = MemoryTransport::pair(id_of(&key(111)), id_of(&key(112)));
    let target = HolderTarget {
        holder: id_of(&key(holder_seed)),
        reach: Reach::Peer(holder_t.local_peer_id()),
    };
    let targets = [target];
    let dialer = TransportDialer::new("memory", publisher_t, key(113));
    let dialers: [&dyn murm_holder::Dial; 1] = [&dialer];
    let (rounds, ()) = tokio::join!(
        request_acks(replication, &targets, &dialers),
        holder_serves(node, &holder_t, key(holder_seed))
    );
    rounds
}

#[tokio::test]
async fn memory_holder_acquires_and_publishing_is_pending_until_it_acknowledges() {
    let mut publisher = Publisher::new(3).await;
    let holder = node(2);
    holder.agree(publisher.log(), forever()).unwrap();
    let holder_key = id_of(&key(2)).to_bytes();
    let mut replication = publisher.replication(vec![holder_key]);
    assert!(matches!(
        replication.status(),
        ReplicationStatus::Pending { .. }
    ));

    let rounds = ask_memory(&holder, &mut replication, 2).await;
    assert!(matches!(
        rounds[0].result,
        Err(RoundError::Dial(DialError::NotHeld))
    ));
    assert!(matches!(
        replication.status(),
        ReplicationStatus::Pending { .. }
    ));

    let acquired = pull_memory(&holder, &publisher).await.unwrap();
    assert_eq!(
        (acquired.before, acquired.after, acquired.added),
        (None, 2, 3)
    );
    let rounds = ask_memory(&holder, &mut replication, 2).await;
    assert!(rounds[0].result.is_ok(), "{rounds:?}");
    assert_eq!(replication.status(), ReplicationStatus::Replicated);

    publisher.publish(4).await;
    let (head, seq) = publisher.head();
    replication.advance(head, seq);
    assert!(matches!(
        replication.status(),
        ReplicationStatus::Pending { .. }
    ));
    let stale = ask_memory(&holder, &mut replication, 2).await;
    assert!(stale[0].result.is_ok());
    assert!(matches!(
        replication.status(),
        ReplicationStatus::Pending { .. }
    ));
    let acquired = pull_memory(&holder, &publisher).await.unwrap();
    assert_eq!(
        (acquired.before, acquired.after, acquired.added),
        (Some(2), 3, 1)
    );
    ask_memory(&holder, &mut replication, 2).await;
    assert_eq!(replication.status(), ReplicationStatus::Replicated);
}

#[tokio::test]
async fn holder_serves_what_it_holds_and_only_what_it_agreed_to() {
    let publisher = Publisher::new(2).await;
    let holder = node(2);
    holder.agree(publisher.log(), forever()).unwrap();
    pull_memory(&holder, &publisher).await.unwrap();

    let read = |log: [u8; 32]| {
        let holder = &holder;
        async move {
            let (reader_t, holder_t) = MemoryTransport::pair(id_of(&key(121)), id_of(&key(122)));
            let resolver = Resolver::new().with(
                TransportAdapter::new("memory", reader_t, key(123))
                    .with_peers(vec![holder_t.local_peer_id()]),
            );
            let address = LogAddress::new(log, "index.gmi");
            let (read, ()) = tokio::join!(
                resolver.resolve(&address, &[]),
                holder_serves(holder, &holder_t, key(2))
            );
            read
        }
    };
    assert_eq!(
        read(publisher.log()).await.unwrap().chain.editions().len(),
        2
    );

    assert_eq!(holder.sweep(u64::MAX).await, vec![publisher.log()]);
    assert!(read(publisher.log()).await.is_err());
    assert_eq!(holder.head(&publisher.log()).await.unwrap(), None);
}

#[tokio::test]
async fn retention_bounds_logs_and_editions() {
    let publisher = Publisher::new(3).await;
    let holder = HolderNode::new(MemoryBackend::new(), key(2), 1);
    assert!(matches!(
        pull_memory(&holder, &publisher).await,
        Err(HolderError::NotAgreed)
    ));
    holder
        .agree(
            publisher.log(),
            Retention {
                max_editions: 2,
                hold_until_ms: 10,
                max_content_bytes: 0,
            },
        )
        .unwrap();
    assert!(matches!(
        pull_memory(&holder, &publisher).await,
        Err(HolderError::OverBound { have: 3, max: 2 })
    ));
    assert_eq!(holder.head(&publisher.log()).await.unwrap(), None);
    assert!(matches!(
        holder.agree([9; 32], forever()),
        Err(HolderError::TooManyLogs(1))
    ));
    assert!(holder.sweep(9).await.is_empty());
    assert_eq!(holder.sweep(10).await.len(), 1);
}

#[tokio::test]
async fn a_conflicting_log_for_the_same_key_is_refused_and_a_shorter_one_adds_nothing() {
    let publisher = Publisher::new(3).await;
    let holder = node(2);
    holder.agree(publisher.log(), forever()).unwrap();
    pull_memory(&holder, &publisher).await.unwrap();

    let mut rival = Publisher {
        writer: EditionWriter::new(publisher.signer.clone()),
        signer: publisher.signer.clone(),
        editions: vec![],
        store: Holder::new(MemoryBackend::new()),
    };
    for seed in [41, 42] {
        rival.publish(seed).await;
    }
    assert!(matches!(
        pull_memory(&holder, &rival).await,
        Err(HolderError::Conflict(_))
    ));
    assert_eq!(holder.head(&publisher.log()).await.unwrap().unwrap().1, 2);

    let mut prefix = Publisher {
        writer: EditionWriter::new(publisher.signer.clone()),
        signer: publisher.signer.clone(),
        editions: vec![],
        store: Holder::new(MemoryBackend::new()),
    };
    prefix.publish(1).await;
    let kept = pull_memory(&holder, &prefix).await.unwrap();
    assert_eq!((kept.before, kept.after, kept.added), (Some(2), 2, 0));
}

#[path = "holder/hostile.rs"]
mod hostile;

#[tokio::test]
async fn a_holder_refuses_editions_not_signed_by_the_log_key() {
    use stickleback::MunimentStore;
    use stickleback::edition::{EditionExt, edition_topic};

    let wanted = Publisher::new(2).await;
    let foreign = Publisher::new(2).await;
    let store = MunimentStore::<MemoryBackend, EditionExt>::new(MemoryBackend::new());
    for edition in &foreign.editions {
        store
            .insert_indexed_operation(&edition_topic(&wanted.log()), edition, &0u64)
            .await
            .unwrap();
    }
    let liar = hostile::Liar {
        store,
        wanted: wanted.log(),
    };
    let holder = node(2);
    holder.agree(wanted.log(), forever()).unwrap();
    let (holder_t, liar_t) = MemoryTransport::pair(id_of(&key(131)), id_of(&key(132)));
    let resolver = Resolver::new().with(
        TransportAdapter::new("memory", holder_t, key(133))
            .with_peers(vec![liar_t.local_peer_id()]),
    );
    let serve = async {
        let accepted = liar_t.accept(release_alpn()).await.unwrap();
        let _ = lane()
            .serve_noise_accepted(&key(134), accepted, |_| true, liar)
            .await;
    };
    let (acquired, ()) = tokio::join!(holder.acquire(&resolver, wanted.log(), &[]), serve);
    assert!(
        matches!(acquired, Err(HolderError::Resolve(_))),
        "{acquired:?}"
    );
    assert_eq!(holder.head(&wanted.log()).await.unwrap(), None);
}

#[test]
fn acknowledgements_bind_holder_log_head_and_challenge() {
    let (holder, log, head, challenge) = (key(2), [7; 32], [8; 32], [9; 32]);
    let ack = Ack::sign(&holder, log, head, 3, challenge, false);
    let who = holder.public_key().to_bytes();
    assert_eq!(ack.verify(&who, &log, &challenge), Ok(()));
    assert_eq!(Ack::decode(&ack.encode()).unwrap(), ack);
    assert_eq!(
        ack.verify(&who, &log, &[1; 32]),
        Err(AckError::WrongChallenge)
    );
    assert_eq!(
        ack.verify(&who, &[1; 32], &challenge),
        Err(AckError::WrongLog)
    );
    assert_eq!(
        ack.verify(&[1; 32], &log, &challenge),
        Err(AckError::WrongHolder)
    );
    let mut claims = ack.encode();
    claims[132] = 1;
    assert_eq!(
        Ack::decode(&claims).unwrap().verify(&who, &log, &challenge),
        Err(AckError::BadSignature)
    );
    let mut bytes = ack.encode();
    bytes[64] ^= 1;
    assert_eq!(
        Ack::decode(&bytes).unwrap().verify(&who, &log, &challenge),
        Err(AckError::BadSignature)
    );
    let mut replication = Replication::new(log, head, 3, vec![[5; 32]]);
    assert_eq!(
        replication.accept(&ack, &challenge),
        Err(AckError::WrongHolder)
    );
    assert!(matches!(
        replication.status(),
        ReplicationStatus::Pending { .. }
    ));
    assert_eq!(
        Replication::new(log, head, 3, vec![]).status(),
        ReplicationStatus::Unconfigured
    );
}

#[tokio::test]
async fn noise_tcp_holder_acquires_and_acknowledges() {
    let publisher = Publisher::new(3).await;
    let holder = node(5);
    holder.agree(publisher.log(), forever()).unwrap();
    let (publisher_key, holder_key) = (key(4), key(5));

    let publisher_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let publisher_addr = publisher_listener.local_addr().unwrap();
    let serve_publisher = async {
        let Ok(Ok((tcp, _))) =
            tokio::time::timeout(Duration::from_secs(10), publisher_listener.accept()).await
        else {
            return;
        };
        let _ = lane()
            .serve_noise(
                &publisher_key,
                tcp,
                &IngressContext::noise(),
                |_| true,
                publisher.store.session(),
            )
            .await;
    };
    let hint = Hint::parse(&format!(
        "noise+tcp://{publisher_addr}/{}",
        hex(&id_of(&key(4)).to_bytes())
    ))
    .unwrap();
    let hints = [hint];
    let resolver = Resolver::new().with(NoiseTcpAdapter::new(key(6)));
    let (acquired, ()) = tokio::join!(
        holder.acquire(&resolver, publisher.log(), &hints),
        serve_publisher
    );
    assert_eq!(acquired.unwrap().after, 2);

    let holder_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let holder_addr = holder_listener.local_addr().unwrap();
    let serve_holder = async {
        let Ok(Ok((tcp, _))) =
            tokio::time::timeout(Duration::from_secs(10), holder_listener.accept()).await
        else {
            return;
        };
        let _ = lane()
            .serve_noise(
                &holder_key,
                tcp,
                &IngressContext::noise(),
                |_| true,
                holder.service(),
            )
            .await;
    };
    let mut replication = publisher.replication(vec![id_of(&key(5)).to_bytes()]);
    let target = HolderTarget {
        holder: id_of(&key(5)),
        reach: Reach::NoiseTcp(holder_addr),
    };
    let dialer = NoiseTcpDialer::new(key(7));
    let dialers: [&dyn murm_holder::Dial; 1] = [&dialer];
    let targets = [target];
    let (rounds, ()) = tokio::join!(
        request_acks(&mut replication, &targets, &dialers),
        serve_holder
    );
    assert!(rounds[0].result.is_ok(), "{rounds:?}");
    assert_eq!(replication.status(), ReplicationStatus::Replicated);

    let other = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let other_addr = other.local_addr().unwrap();
    let impostor = node(8);
    impostor.agree(publisher.log(), forever()).unwrap();
    let serve_other = async {
        if let Ok(Ok((tcp, _))) =
            tokio::time::timeout(Duration::from_secs(10), other.accept()).await
        {
            let _ = lane()
                .serve_noise(
                    &key(8),
                    tcp,
                    &IngressContext::noise(),
                    |_| true,
                    impostor.service(),
                )
                .await;
        }
    };
    let mut fresh = publisher.replication(vec![id_of(&key(5)).to_bytes()]);
    let target = HolderTarget {
        holder: id_of(&key(5)),
        reach: Reach::NoiseTcp(other_addr),
    };
    let targets = [target];
    let (rounds, ()) = tokio::join!(request_acks(&mut fresh, &targets, &dialers), serve_other);
    assert!(rounds[0].result.is_err());
    assert!(matches!(fresh.status(), ReplicationStatus::Pending { .. }));
}

#[test]
fn the_pool_setting_shows_each_routes_tier_and_refuses_below_the_floor() {
    let target = |seed: u8| HolderTarget {
        holder: id_of(&key(seed)),
        reach: Reach::Peer(id_of(&key(seed))),
    };
    let mesh = PoolId::PersonalMesh;
    let named = PoolId::Named("friends".into());
    let setting = PoolSetting {
        pools: vec![
            Pool {
                id: mesh.clone(),
                routes: vec![PoolRoute {
                    target: target(1),
                    class: CarrierClass::Iroh,
                }],
            },
            Pool {
                id: named.clone(),
                routes: vec![
                    PoolRoute {
                        target: target(2),
                        class: CarrierClass::Reticulum,
                    },
                    PoolRoute {
                        target: target(3),
                        class: CarrierClass::Onion,
                    },
                ],
            },
        ],
        selected: vec![mesh.clone(), named.clone(), PoolId::Named("gone".into())],
        floor: Resolution::MeshPseudonym,
    };
    let plan = setting.plan(true);
    let kept: Vec<_> = plan
        .routes
        .iter()
        .map(|Planned { pool, tier, .. }| ((*pool).clone(), tier.resolution))
        .collect();
    assert_eq!(
        kept,
        vec![
            (named.clone(), Resolution::MeshPseudonym),
            (named, Resolution::Hidden)
        ]
    );
    assert_eq!(plan.below_floor.len(), 1);
    assert_eq!(plan.below_floor[0].pool, &mesh);
    assert_eq!(plan.unknown_pools.len(), 1);
    assert_eq!(plan.targets().len(), 2);
    assert!(
        plan.routes
            .iter()
            .all(|p| p.tier.data == murm_holder::DataVisible::Sealed)
    );
}

#[tokio::test]
async fn a_restarted_holder_keeps_what_is_agreed_and_forgets_what_is_not() {
    use murm_holder::Agreement;

    let (kept, dropped) = (Publisher::new(2).await, Publisher::new(3).await);
    let agree = |publisher: &Publisher| Agreement {
        log: publisher.log(),
        retention: forever(),
        hints: vec![],
    };
    let disk = MemoryBackend::new();
    let first = HolderNode::new(disk.clone(), key(2), 4);
    let both = [agree(&kept), agree(&dropped)];
    assert_eq!(first.settle(&both).await.unwrap(), Vec::<[u8; 32]>::new());
    pull_memory(&first, &kept).await.unwrap();
    pull_memory(&first, &dropped).await.unwrap();
    drop(first);

    let second = HolderNode::new(disk.clone(), key(2), 4);
    assert_eq!(second.settle(&both[..1]).await.unwrap(), [dropped.log()]);
    assert_eq!(second.head(&kept.log()).await.unwrap(), Some(kept.head()));
    assert_eq!(second.head(&dropped.log()).await.unwrap(), None);
    assert!(second.is_agreed(&kept.log()) && !second.is_agreed(&dropped.log()));

    let small = HolderNode::new(MemoryBackend::new(), key(2), 1);
    assert!(matches!(
        small.settle(&both).await,
        Err(HolderError::TooManyLogs(1))
    ));
}

#[tokio::test]
async fn a_refresh_round_reads_every_hinted_log_and_lets_lapsed_ones_go() {
    use murm_holder::Agreement;

    let (live, lapsed) = (Publisher::new(2).await, Publisher::new(2).await);
    let holder = node(2);
    let (holder_t, publisher_t) = MemoryTransport::pair(id_of(&key(101)), id_of(&key(102)));
    let agree = |publisher: &Publisher, hold_until_ms| Agreement {
        log: publisher.log(),
        retention: Retention {
            max_editions: 8,
            hold_until_ms,
            max_content_bytes: 0,
        },
        hints: vec![Hint::Peer(publisher_t.local_peer_id())],
    };
    let agreements = [agree(&live, u64::MAX), agree(&lapsed, 10)];
    holder.settle(&agreements).await.unwrap();
    let resolver = Resolver::new().with(
        TransportAdapter::new("memory", holder_t, key(103))
            .with_peers(vec![publisher_t.local_peer_id()]),
    );
    let (round, ()) = tokio::join!(
        holder.refresh(&resolver, &agreements, 11),
        publisher_serves(&live, &publisher_t, key(104))
    );
    assert_eq!(round.len(), 1);
    assert_eq!(round[0].0, live.log());
    assert_eq!(round[0].1.as_ref().unwrap().after, 1);
    assert!(!holder.is_agreed(&lapsed.log()));
}
