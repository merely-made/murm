use std::sync::Arc;
use std::time::Duration;

use muniment::{Backend, MemoryBackend, StoreError, TransactFn, WriteOp};
use murm_holder::{
    Agreement, Allowance, Dial, DialError, Errand, HolderNode, HolderTarget, Reach, Retention,
    RoundError, push, push_content,
};
use murm_resolve::Local;
use murm_sync::{StreamSession, StreamSyncLimits};
use transport::content::HeldContent;

mod support;
use support::*;

const KIB: usize = 1024;

struct From<'a> {
    node: &'a HolderNode<MemoryBackend>,
    own_device: bool,
}

impl Dial for From<'_> {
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
            let limits =
                StreamSyncLimits::new(64 * 1024, 64 << 20, Duration::from_secs(20)).unwrap();
            let (near, far) = tokio::io::duplex(64 * KIB);
            let mut service = self.node.service();
            if self.own_device {
                service = service.for_own_device();
            }
            let (sent, _) = tokio::join!(errand.run(near, limits), service.run(far, limits));
            sent.map(|_| ())
                .map_err(|error| DialError::Lane(error.into()))
        })
    }
}

fn here() -> [HolderTarget; 1] {
    [HolderTarget {
        holder: id_of(&key(2)),
        reach: Reach::Peer(id_of(&key(2))),
    }]
}

fn allowance(max_logs: usize, total_kib: usize, each_kib: usize) -> Allowance {
    Allowance {
        max_logs,
        max_total_bytes: (total_kib * KIB) as u64,
        each: Retention {
            max_content_bytes: (each_kib * KIB) as u64,
            ..forever()
        },
    }
}

fn open_to(backend: &MemoryBackend, allowance: Allowance) -> HolderNode<MemoryBackend> {
    let mut node = HolderNode::new(backend.clone(), key(2), 8);
    node.allow_own_devices(allowance);
    node
}

async fn clip(seed: u8, kib: usize) -> (Publisher, Arc<HeldContent>) {
    let content = Arc::new(HeldContent::new(vec![seed; kib * KIB]));
    let mut publisher = Publisher::new(0).await;
    publisher.publish_content(&content).await;
    (publisher, content)
}

async fn bring(
    node: &HolderNode<MemoryBackend>,
    own_device: bool,
    (publisher, content): &(Publisher, Arc<HeldContent>),
) -> (Result<(), RoundError>, Result<(), RoundError>) {
    let dialer = From { node, own_device };
    let log = publisher.log();
    let chain = publisher.store.chain(&log).await.unwrap().unwrap();
    let pushed = push(&chain, log, &here(), &[&dialer])
        .await
        .remove(0)
        .result;
    let sent = push_content(content, log, &here(), &[&dialer]).await;
    (pushed, sent.into_iter().next().unwrap().result)
}

async fn holds(node: &HolderNode<MemoryBackend>, clip: &(Publisher, Arc<HeldContent>)) -> bool {
    let (log, digest) = (clip.0.log(), clip.1.digest());
    node.content(&log, &digest).await.unwrap().is_some()
}

#[tokio::test]
async fn an_own_device_may_bring_a_log_nobody_listed_and_a_stranger_may_not() {
    let node = open_to(&MemoryBackend::new(), allowance(4, 64, 64));
    let clip = clip(1, 8).await;

    let (pushed, sent) = bring(&node, false, &clip).await;
    assert!(pushed.is_err() && sent.is_err());
    assert!(!node.is_agreed(&clip.0.log()) && node.brought_logs().is_empty());

    let (pushed, sent) = bring(&node, true, &clip).await;
    assert!(pushed.is_ok() && sent.is_ok(), "{pushed:?} {sent:?}");
    assert_eq!(node.brought_logs(), vec![clip.0.log()]);
    assert!(holds(&node, &clip).await);
}

#[tokio::test]
async fn a_holder_with_no_allowance_takes_nothing_unlisted() {
    let node = node(2);
    let clip = clip(1, 1).await;
    let (pushed, sent) = bring(&node, true, &clip).await;
    assert!(pushed.is_err() && sent.is_err());
    assert!(!node.is_agreed(&clip.0.log()));
}

#[tokio::test]
async fn brought_logs_share_one_size_limit_and_one_count() {
    let node = open_to(&MemoryBackend::new(), allowance(2, 20, 16));
    let (first, second, third) = (clip(1, 12).await, clip(2, 12).await, clip(3, 1).await);

    assert!(bring(&node, true, &first).await.1.is_ok());
    let (pushed, sent) = bring(&node, true, &second).await;
    assert!(pushed.is_ok() && sent.is_err(), "{pushed:?} {sent:?}");
    assert!(holds(&node, &first).await && !holds(&node, &second).await);

    assert!(bring(&node, true, &third).await.0.is_err());
    assert!(node.put_down(&second.0.log()).await.unwrap());
    assert!(bring(&node, true, &third).await.1.is_ok());

    assert!(node.put_down(&first.0.log()).await.unwrap());
    assert!(!holds(&node, &first).await);
    assert!(bring(&node, true, &second).await.1.is_ok());
}

#[tokio::test]
async fn brought_logs_outlive_a_restart_and_listed_ones_are_not_put_down() {
    let backend = MemoryBackend::new();
    let (brought, listed) = (clip(1, 4).await, clip(2, 4).await);
    let agreement = Agreement {
        log: listed.0.log(),
        retention: forever(),
        hints: vec![],
    };
    let node = open_to(&backend, allowance(4, 64, 64));
    node.settle(std::slice::from_ref(&agreement)).await.unwrap();
    assert!(bring(&node, true, &brought).await.1.is_ok());
    assert!(bring(&node, false, &listed).await.1.is_ok());
    assert!(!node.put_down(&listed.0.log()).await.unwrap());
    drop(node);

    let node = open_to(&backend, allowance(4, 64, 64));
    let dropped = node.settle(std::slice::from_ref(&agreement)).await.unwrap();
    assert!(dropped.is_empty());
    assert_eq!(node.brought_logs(), vec![brought.0.log()]);
    assert!(holds(&node, &brought).await && holds(&node, &listed).await);

    assert!(node.put_down(&brought.0.log()).await.unwrap());
    drop(node);
    let node = open_to(&backend, allowance(4, 64, 64));
    node.settle(&[agreement]).await.unwrap();
    assert!(node.brought_logs().is_empty() && !holds(&node, &brought).await);
}

/// Stores slowly, so a sender is done before what it pushed is.
#[derive(Clone)]
struct Slow(MemoryBackend);

#[async_trait::async_trait]
impl Backend for Slow {
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        self.0.get(key).await
    }

    async fn put(&self, key: &str, bytes: &[u8]) -> Result<(), StoreError> {
        tokio::time::sleep(Duration::from_millis(50)).await;
        self.0.put(key, bytes).await
    }

    async fn delete(&self, key: &str) -> Result<(), StoreError> {
        self.0.delete(key).await
    }

    async fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        self.0.list(prefix).await
    }

    async fn scan(&self, start: &str, end: &str) -> Result<Vec<String>, StoreError> {
        self.0.scan(start, end).await
    }

    async fn apply(&self, ops: &[WriteOp]) -> Result<(), StoreError> {
        tokio::time::sleep(Duration::from_millis(50)).await;
        self.0.apply(ops).await
    }

    async fn transact(&self, f: TransactFn) -> Result<(), StoreError> {
        tokio::time::sleep(Duration::from_millis(50)).await;
        self.0.transact(f).await
    }
}

struct Detached<'a>(&'a HolderNode<Slow>);

impl Dial for Detached<'_> {
    fn name(&self) -> &'static str {
        "detached"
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
            let limits =
                StreamSyncLimits::new(64 * 1024, 64 << 20, Duration::from_secs(20)).unwrap();
            let (near, far) = tokio::io::duplex(64 * KIB);
            tokio::task::spawn_local(self.0.service().for_own_device().run(far, limits));
            let sent = errand.run(near, limits).await;
            sent.map(|_| ())
                .map_err(|error| DialError::Lane(error.into()))
        })
    }
}

#[tokio::test]
async fn content_sent_before_the_holder_has_stored_the_push_still_lands() {
    let mut node = HolderNode::new(Slow(MemoryBackend::new()), key(2), 8);
    node.allow_own_devices(allowance(4, 64, 64));
    let (publisher, content) = clip(1, 8).await;
    let log = publisher.log();
    let chain = publisher.store.chain(&log).await.unwrap().unwrap();
    let dialer = Detached(&node);

    let work = async {
        let mut pushed = push(&chain, log, &here(), &[&dialer]).await;
        pushed.remove(0).result.unwrap();
        assert!(node.chain(&log).await.unwrap().is_none(), "not stored yet");
        let mut sent = push_content(&content, log, &here(), &[&dialer]).await;
        sent.remove(0).result.unwrap();
    };
    tokio::task::LocalSet::new().run_until(work).await;
    assert!(
        node.content(&log, &content.digest())
            .await
            .unwrap()
            .is_some()
    );
}
