use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use identity::Ed25519Keypair;
use transport::content::{ContentError, ContentReader, ContentSource, HeldContent, SLICE_BYTES};
use transport::{Alpn, NetworkStampPolicy, PeerID, ReticulumInterface, ReticulumTransport};

const SNAPSHOT: usize = 24 * 1024 * 1024;
const IDLE: Duration = Duration::from_secs(20);

#[derive(Default)]
struct Source(Mutex<HashMap<[u8; 32], Arc<HeldContent>>>);

impl Source {
    fn hold(&self, as_digest: Option<[u8; 32]>, bytes: Vec<u8>) -> [u8; 32] {
        let held = HeldContent::new(bytes);
        let digest = as_digest.unwrap_or_else(|| held.digest());
        self.0.lock().unwrap().insert(digest, Arc::new(held));
        digest
    }
}

impl ContentSource for Source {
    fn content(&self, digest: &[u8; 32]) -> Option<Arc<HeldContent>> {
        self.0.lock().unwrap().get(digest).cloned()
    }
}

fn snapshot() -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    (0..SNAPSHOT / 8)
        .flat_map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_le_bytes()
        })
        .collect()
}

async fn bind(seed: u8, interface: ReticulumInterface) -> ReticulumTransport {
    ReticulumTransport::builder(&Ed25519Keypair::from_seed([seed; 32]))
        .network_stamps(NetworkStampPolicy::rns_1_6_0())
        .alpns(vec![Alpn::new("mere/release/v1")])
        .interfaces(vec![interface])
        .announce_interval(Duration::from_millis(500))
        .bind()
        .await
        .unwrap()
}

async fn pair() -> (Arc<ReticulumTransport>, ReticulumTransport, PeerID) {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let addr = format!("127.0.0.1:{port}").parse().unwrap();
    let holder = bind(31, ReticulumInterface::TcpServer { bind: addr }).await;
    let reader = bind(32, ReticulumInterface::TcpClient { addr }).await;
    let peer = PeerID::from_public_key(Ed25519Keypair::from_seed([31; 32]).public_key());
    (Arc::new(holder), reader, peer)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_24_mib_snapshot_crosses_reticulum_and_verifies_slice_by_slice() {
    let (holder, reader, peer) = pair().await;
    let source = Arc::new(Source::default());
    let bytes = snapshot();
    let digest = source.hold(None, bytes.clone());
    let serving = holder.clone();
    let served = source.clone();
    let task = tokio::spawn(async move { serving.serve_content(served).await });

    let started = std::time::Instant::now();
    let mut content = ContentReader::new(digest, SNAPSHOT as u64);
    reader.fetch_content(peer, &mut content, IDLE).await.unwrap();
    println!("24 MiB in {:?}", started.elapsed());
    assert!(content.finish().unwrap() == bytes);

    let mut absent = ContentReader::new([5; 32], SNAPSHOT as u64);
    assert!(matches!(
        reader.fetch_content(peer, &mut absent, IDLE).await,
        Err(ContentError::NotHeld)
    ));
    task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tampered_slice_is_refused_and_the_read_resumes_from_what_verified() {
    let (holder, reader, peer) = pair().await;
    let source = Arc::new(Source::default());
    let bytes: Vec<u8> = snapshot()[..3 * SLICE_BYTES as usize].to_vec();
    let digest = *blake3::hash(&bytes).as_bytes();
    let mut altered = bytes.clone();
    altered[SLICE_BYTES as usize + 9] ^= 1;
    source.hold(Some(digest), altered);
    let serving = holder.clone();
    let served = source.clone();
    let task = tokio::spawn(async move { serving.serve_content(served).await });

    let mut content = ContentReader::new(digest, SNAPSHOT as u64);
    assert!(matches!(
        reader.fetch_content(peer, &mut content, IDLE).await,
        Err(ContentError::Refused { offset: 0, .. })
    ));

    let honest = HeldContent::new(bytes.clone());
    content.accept(&honest.slice(0).unwrap()).unwrap();
    assert!(matches!(
        reader.fetch_content(peer, &mut content, IDLE).await,
        Err(ContentError::Refused { offset, .. }) if offset == SLICE_BYTES
    ));
    source.hold(None, bytes.clone());
    reader.fetch_content(peer, &mut content, IDLE).await.unwrap();
    assert!(content.finish().unwrap() == bytes);
    task.abort();
}
