use std::sync::Arc;
use std::time::Duration;

use muniment::MemoryBackend;
use murm_holder::{
    Agreement, Dial, DialError, Errand, HolderError, HolderNode, HolderTarget, Reach, Replication,
    ReplicationStatus, Retention, RoundError, push, push_content, request_acks,
};
use murm_resolve::{
    Ask, Carrier, Failure, Local, LogAddress, Pull, PullError, ResolveError, Resolver, Route,
};
use murm_sync::{StreamSession, StreamSyncLimits, StreamSyncOutcome};
use transport::content::{ContentSource, HeldContent, SLICE_BYTES};

mod support;
use support::*;

const MIB: usize = 1024 * 1024;

fn limits(session: u64) -> StreamSyncLimits {
    StreamSyncLimits::new(64 * 1024, session, Duration::from_secs(20)).unwrap()
}

fn roomy() -> StreamSyncLimits {
    limits(64 * MIB as u64)
}

struct Direct<'a> {
    node: &'a HolderNode<MemoryBackend>,
    limits: StreamSyncLimits,
}

impl Dial for Direct<'_> {
    fn name(&self) -> &'static str {
        "direct"
    }

    fn handles(&self, _reach: &Reach) -> bool {
        true
    }

    fn run<'a>(
        &'a self,
        _target: &'a HolderTarget,
        _key: [u8; 32],
        errand: Errand,
    ) -> Local<'a, Result<(), DialError>> {
        Box::pin(async move {
            let (near, far) = tokio::io::duplex(64 * 1024);
            let (sent, _) = tokio::join!(
                errand.run(near, self.limits),
                self.node.service().run(far, self.limits)
            );
            sent.map(|_| ())
                .map_err(|error| DialError::Lane(error.into()))
        })
    }
}

enum Serving {
    Node(Arc<HolderNode<MemoryBackend>>),
    Publisher(murm_resolve::Holder<MemoryBackend>, Arc<dyn ContentSource>),
}

struct Reading {
    from: Vec<Serving>,
    limits: StreamSyncLimits,
}

impl Carrier for Reading {
    fn name(&self) -> &'static str {
        "direct"
    }

    fn routes<'a>(&'a self, _ask: &'a Ask<'a>) -> Local<'a, Vec<Route>> {
        let route = |index: usize| Route {
            label: index.to_string(),
            peer: None,
            expected: None,
            addr: None,
        };
        Box::pin(async move { (0..self.from.len()).map(route).collect() })
    }

    fn pull<'a>(
        &'a self,
        route: &'a Route,
        _ask: &'a Ask<'a>,
        session: Pull,
    ) -> Local<'a, Result<StreamSyncOutcome, PullError>> {
        Box::pin(async move {
            let (near, far) = tokio::io::duplex(64 * 1024);
            let index: usize = route.label.parse().unwrap();
            let serve = async {
                match &self.from[index] {
                    Serving::Node(node) => node.service().run(far, self.limits).await,
                    Serving::Publisher(holder, source) => {
                        let session = holder.session().with_content(source.clone());
                        session.run(far, self.limits).await
                    },
                }
            };
            let (read, _) = tokio::join!(session.run(near, self.limits), serve);
            read.map_err(|error| PullError::Lane(error.into()))
        })
    }
}

fn reader(from: Vec<Serving>, limits: StreamSyncLimits) -> Resolver {
    Resolver::new().with(Reading { from, limits })
}

struct Fixed(Vec<([u8; 32], Arc<HeldContent>)>);

impl ContentSource for Fixed {
    fn content(&self, digest: &[u8; 32]) -> Option<Arc<HeldContent>> {
        let found = self.0.iter().find(|(known, _)| known == digest);
        found.map(|(_, held)| held.clone())
    }
}

fn page(seed: u8, len: usize) -> Arc<HeldContent> {
    let bytes: Vec<u8> = (0..len)
        .map(|at| (at % 251) as u8 ^ seed ^ (at >> 16) as u8)
        .collect();
    Arc::new(HeldContent::new(bytes))
}

fn holding(max_content_bytes: usize) -> Retention {
    Retention {
        max_content_bytes: max_content_bytes as u64,
        ..forever()
    }
}

fn here() -> [HolderTarget; 1] {
    [HolderTarget {
        holder: id_of(&key(2)),
        reach: Reach::Peer(id_of(&key(2))),
    }]
}

async fn push_log(node: &HolderNode<MemoryBackend>, publisher: &Publisher) {
    let chain = publisher.store.chain(&publisher.log()).await;
    let dialer = Direct {
        node,
        limits: roomy(),
    };
    let chain = chain.unwrap().unwrap();
    let rounds = push(&chain, publisher.log(), &here(), &[&dialer]).await;
    assert!(rounds[0].result.is_ok(), "{rounds:?}");
}

async fn deposit(
    node: &HolderNode<MemoryBackend>,
    log: [u8; 32],
    content: &Arc<HeldContent>,
    limits: StreamSyncLimits,
) -> Result<(), RoundError> {
    let dialer = Direct { node, limits };
    push_content(content, log, &here(), &[&dialer])
        .await
        .remove(0)
        .result
}

async fn acknowledged(node: &HolderNode<MemoryBackend>, replication: &mut Replication) {
    let dialer = Direct {
        node,
        limits: roomy(),
    };
    let rounds = request_acks(replication, &here(), &[&dialer]).await;
    assert!(rounds[0].result.is_ok(), "{rounds:?}");
}

#[tokio::test]
async fn a_holder_gives_out_the_pages_once_the_publisher_is_gone() {
    let mut publisher = Publisher::new(0).await;
    let first = page(1, 3 * MIB + 7);
    publisher.publish_content(&first).await;
    let log = publisher.log();
    let holder = Arc::new(node(2));
    holder.agree(log, holding(8 * MIB)).unwrap();
    push_log(&holder, &publisher).await;

    let mut replication = publisher.replication(vec![id_of(&key(2)).to_bytes()]);
    let mut history = publisher.replication(vec![id_of(&key(2)).to_bytes()]);
    replication = replication.with_content();
    acknowledged(&holder, &mut replication).await;
    acknowledged(&holder, &mut history).await;
    assert_eq!(history.status(), ReplicationStatus::Replicated);
    assert!(matches!(
        replication.status(),
        ReplicationStatus::Pending { .. }
    ));

    let short = limits(MIB as u64);
    deposit(&holder, log, &first, short).await.unwrap();
    acknowledged(&holder, &mut replication).await;
    assert_eq!(replication.status(), ReplicationStatus::Replicated);
    drop(publisher);

    let resolver = reader(vec![Serving::Node(holder.clone())], short);
    let read = resolver
        .resolve(&LogAddress::new(log, "index.gmi"), &[])
        .await
        .unwrap();
    let digest = read.selected.body.content.digest();
    let bytes = resolver.content(log, digest, &[], u64::MAX).await.unwrap();
    assert_eq!(bytes, first.bytes());

    let small = resolver.content(log, digest, &[], MIB as u64).await;
    assert!(matches!(small, Err(ResolveError::NoContent { .. })));
}

#[tokio::test]
async fn content_is_taken_only_when_an_agreed_log_names_it_and_it_fits() {
    let mut publisher = Publisher::new(0).await;
    let named = page(1, 100_000);
    publisher.publish_content(&named).await;
    let log = publisher.log();
    let holder = node(2);
    let refused = |result| {
        assert!(matches!(
            result,
            Err(RoundError::Dial(DialError::ContentRefused))
        ));
    };
    refused(deposit(&holder, log, &named, roomy()).await);
    holder.agree(log, holding(100_000)).unwrap();
    refused(deposit(&holder, log, &named, roomy()).await);
    push_log(&holder, &publisher).await;
    refused(deposit(&holder, log, &page(2, 50), roomy()).await);
    holder.agree(log, holding(99_999)).unwrap();
    refused(deposit(&holder, log, &named, roomy()).await);
    holder.agree(log, holding(100_000)).unwrap();
    deposit(&holder, log, &named, roomy()).await.unwrap();
    let kept = holder.content(&log, &named.digest()).await.unwrap();
    assert_eq!(kept.unwrap(), named.bytes());

    let holder = Arc::new(holder);
    let resolver = reader(vec![Serving::Node(holder.clone())], roomy());
    let unnamed = resolver.content(log, [9; 32], &[], u64::MAX).await;
    let Err(ResolveError::NoContent { attempts }) = unnamed else {
        panic!("unnamed content was given out");
    };
    assert!(matches!(attempts[0].result, Err(Failure::NotHeld)));
    holder.release(&log).await;
    let kept = holder.content(&log, &named.digest()).await.unwrap();
    assert!(kept.is_none());
}

#[tokio::test]
async fn the_newest_pages_stay_within_the_limit_and_over_a_restart() {
    let mut publisher = Publisher::new(0).await;
    let pages: Vec<_> = (1..=3).map(|seed| page(seed, 1000)).collect();
    for held in &pages {
        publisher.publish_content(held).await;
    }
    let log = publisher.log();
    let source: Arc<dyn ContentSource> = Arc::new(Fixed(
        pages.iter().map(|p| (p.digest(), p.clone())).collect(),
    ));
    let resolver = reader(vec![Serving::Publisher(publisher.store, source)], roomy());
    let agree = |bytes| {
        [Agreement {
            log,
            retention: holding(bytes),
            hints: vec![],
        }]
    };
    let disk = MemoryBackend::new();
    let holder = HolderNode::new(disk.clone(), key(2), 4);
    holder.settle(&agree(2500)).await.unwrap();
    let got = holder.acquire(&resolver, log, &[]).await.unwrap();
    assert_eq!((got.added, got.content, got.content_missing), (3, 2, 1));
    let again = holder.acquire(&resolver, log, &[]).await.unwrap();
    assert_eq!(
        (again.added, again.content, again.content_missing),
        (0, 0, 1)
    );

    let held = async |holder: &HolderNode<MemoryBackend>| {
        let mut held = vec![];
        for page in &pages {
            let bytes = holder.content(&log, &page.digest()).await.unwrap();
            held.push(bytes.is_some());
        }
        held
    };
    assert_eq!(held(&holder).await, [false, true, true]);
    drop(holder);
    let holder = HolderNode::new(disk.clone(), key(2), 4);
    holder.settle(&agree(2500)).await.unwrap();
    assert_eq!(held(&holder).await, [false, true, true]);
    holder.settle(&agree(1500)).await.unwrap();
    assert_eq!(held(&holder).await, [false, false, true]);
    holder.settle(&agree(0)).await.unwrap();
    assert_eq!(held(&holder).await, [false, false, false]);
    let history = holder.acquire(&resolver, log, &[]).await.unwrap();
    assert_eq!((history.content, history.content_missing), (0, 0));
    assert_eq!(holder.settle(&[]).await.unwrap(), [log]);
    assert!(matches!(
        holder.acquire(&resolver, log, &[]).await,
        Err(HolderError::NotAgreed)
    ));
}

#[tokio::test]
async fn a_lying_holder_is_refused_and_another_finishes_the_read() {
    let mut publisher = Publisher::new(0).await;
    let slice = SLICE_BYTES as usize;
    let good = page(1, 3 * slice);
    publisher.publish_content(&good).await;
    let log = publisher.log();
    let mut changed = good.bytes().to_vec();
    changed[slice + 5] ^= 1;
    let source = |held| -> Arc<dyn ContentSource> { Arc::new(Fixed(vec![(good.digest(), held)])) };
    let twin = murm_resolve::Holder::new(MemoryBackend::new());
    twin.hold(&publisher.editions).await;
    let liar = Serving::Publisher(twin, source(Arc::new(HeldContent::new(changed))));
    let honest = Serving::Publisher(publisher.store, source(good.clone()));
    let resolver = reader(vec![liar], roomy());
    let refused = resolver.content(log, good.digest(), &[], u64::MAX).await;
    let Err(ResolveError::NoContent { attempts }) = refused else {
        panic!("changed content was accepted");
    };
    assert!(matches!(attempts[0].result, Err(Failure::Unreachable(_))));

    let resolver = reader(vec![liar_again(&good), honest], roomy());
    let read = resolver.content(log, good.digest(), &[], u64::MAX).await;
    assert_eq!(read.unwrap(), good.bytes());
}

fn liar_again(good: &Arc<HeldContent>) -> Serving {
    let nothing = murm_resolve::Holder::new(MemoryBackend::new());
    Serving::Publisher(
        nothing,
        Arc::new(Fixed(vec![(good.digest(), good.clone())])),
    )
}
