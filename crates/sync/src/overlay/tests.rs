mod directory;
mod killed;
mod live_rule;
mod mount;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use identity::{IdentityProvider, InMemoryProvider};
use transport::{IrohTransport, IrohTransportBuilder, PeerID, Transport};

use super::topics::LiveRule;
use super::{GossipHandle, IrohOverlay, IrohOverlayBuilder};

fn carrier_builder(seed: [u8; 32]) -> (IrohTransportBuilder<'static>, PeerID) {
    let provider = InMemoryProvider::from_seed(seed);
    let peer = PeerID::from_public_key(provider.master_public_key());
    (IrohTransport::builder(provider.master_keypair()), peer)
}

async fn mounted(seed: [u8; 32], overlay: IrohOverlayBuilder) -> IrohOverlay {
    let (builder, _) = carrier_builder(seed);
    let carrier = within("bind", Duration::from_secs(10), builder.loopback().bind())
        .await
        .expect("bind");
    overlay.mount(Arc::new(carrier)).await.expect("mount")
}

async fn gossiping(seed: [u8; 32]) -> IrohOverlay {
    mounted(seed, IrohOverlay::builder().gossip()).await
}

async fn within<T>(what: &str, limit: Duration, future: impl Future<Output = T>) -> T {
    tokio::time::timeout(limit, future)
        .await
        .unwrap_or_else(|_| panic!("{what} took over {limit:?}"))
}

async fn close_quietly(overlay: &IrohOverlay, who: &str) {
    if tokio::time::timeout(Duration::from_secs(10), overlay.close())
        .await
        .is_err()
    {
        println!("{who}: close stalled past 10 s; dropping the endpoint");
    }
}

async fn delivered(from: &GossipHandle, to: &GossipHandle, payload: &[u8], what: &str) {
    use tokio_stream::StreamExt;
    let mut rx = to.subscribe();
    within(what, Duration::from_secs(20), async {
        loop {
            from.publish(payload.to_vec()).await.expect("publish");
            tokio::select! {
                msg = rx.next() => {
                    if let Some(Ok(bytes)) = msg && bytes == payload { break }
                }
                _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
        }
    })
    .await;
}

async fn joined_pair(
    (alice_seed, bob_seed): ([u8; 32], [u8; 32]),
    topic: [u8; 32],
    both_dial: bool,
) -> (IrohOverlay, GossipHandle, IrohOverlay, GossipHandle) {
    let alice = gossiping(alice_seed).await;
    let bob = gossiping(bob_seed).await;
    let (alice_id, bob_id) = (alice.local_peer_id(), bob.local_peer_id());
    alice
        .add_peer(bob.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    alice.set_topics(bob_id, &[topic]).await.unwrap();
    bob.add_peer(alice.endpoint_addr().await.unwrap())
        .await
        .unwrap();
    let (alice_handle, bob_handle) = within("subscribe", Duration::from_secs(10), async {
        if both_dial {
            bob.set_topics(alice_id, &[topic]).await.unwrap();
            tokio::join!(alice.subscribe(topic), bob.subscribe(topic))
        } else {
            let bob_handle = bob.subscribe(topic).await;
            (alice.subscribe(topic).await, bob_handle)
        }
    })
    .await;
    (alice, alice_handle.unwrap(), bob, bob_handle.unwrap())
}

struct Traffic {
    started: std::time::Instant,
    last: Arc<std::sync::atomic::AtomicU64>,
    tasks: [tokio::task::JoinHandle<()>; 2],
}

impl Traffic {
    fn start(sender: PeerID, from: &GossipHandle, to: &GossipHandle) -> Self {
        use std::sync::atomic::Ordering;
        use tokio_stream::StreamExt;
        let started = std::time::Instant::now();
        let last = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (seen, mut incoming) = (Arc::clone(&last), to.subscribe());
        let receive = tokio::spawn(async move {
            while let Some(message) = incoming.next().await {
                if message.is_ok() {
                    seen.store(started.elapsed().as_millis() as u64 + 1, Ordering::SeqCst);
                }
            }
        });
        let from = from.clone();
        let publish = tokio::spawn(async move {
            let mut sequence = 0u64;
            loop {
                sequence += 1;
                let payload = [sender.to_bytes().as_slice(), &sequence.to_le_bytes()].concat();
                let _ = from.publish(payload).await;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        });
        Self {
            started,
            last,
            tasks: [receive, publish],
        }
    }

    fn delivering(&self) -> bool {
        let last = self.last.load(std::sync::atomic::Ordering::SeqCst);
        last > 0 && (self.started.elapsed().as_millis() as u64) < last + 1000
    }
}

impl Drop for Traffic {
    fn drop(&mut self) {
        self.tasks.iter().for_each(|task| task.abort());
    }
}

async fn reads_connected(me: &IrohOverlay, other: PeerID, topic: [u8; 32], rule: LiveRule) -> bool {
    within(
        "directory",
        Duration::from_secs(5),
        me.peers_for_topic_by(topic, rule),
    )
    .await
    .expect("directory")
    .iter()
    .any(|peer| peer.peer == other && peer.connected)
}
