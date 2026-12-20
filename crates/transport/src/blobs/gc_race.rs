use std::time::Duration;

use super::{BlobHash, BlobStore};

#[derive(Clone, Copy)]
enum Kind {
    Memory,
    Disk,
}

#[derive(Clone, Copy)]
enum Put {
    Named,
    Unnamed,
}

async fn puts_while_marking(kind: Kind, put: Put) -> Result<(), String> {
    let (filler, puts, interval) = settings();
    let dir = tempfile::tempdir().map_err(|e| format!("scratch root: {e}"))?;
    let store = match kind {
        Kind::Memory => BlobStore::new_collecting(interval),
        Kind::Disk => BlobStore::open_collecting(dir.path(), interval)
            .await
            .map_err(|e| format!("open: {e:?}"))?,
    };
    for i in 0..filler {
        let hash = iroh_blobs::Hash::new(format!("filler {i}"));
        store
            .store()
            .tags()
            .set(format!("filler/{i}"), hash)
            .await
            .map_err(|e| format!("filler tag: {e:?}"))?;
    }
    let salt = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let mut stored: Vec<BlobHash> = Vec::with_capacity(puts);
    for i in 0..puts {
        let payload = format!("put {salt} {i}").into_bytes();
        let hash = match put {
            Put::Named => store.put_bytes_named(payload, format!("put/{i}")).await,
            Put::Unnamed => store.put_bytes(payload).await,
        }
        .map_err(|e| format!("put {i}: {e:?}"))?;
        check(&store, i, hash, "straight after it returned").await?;
        stored.push(hash);
    }
    tokio::time::sleep(interval.saturating_mul(200)).await;
    for (i, hash) in stored.into_iter().enumerate() {
        check(&store, i, hash, "after it returned").await?;
    }
    Ok(())
}

async fn check(store: &BlobStore, i: usize, hash: BlobHash, when: &str) -> Result<(), String> {
    if store
        .has(hash)
        .await
        .map_err(|e| format!("has {i}: {e:?}"))?
    {
        return Ok(());
    }
    let tagged = tagged(store, hash).await;
    Err(format!(
        "put {i} was collected {when} (still tagged: {tagged})"
    ))
}

async fn tagged(store: &BlobStore, hash: BlobHash) -> bool {
    use n0_future::StreamExt;
    let Ok(mut tags) = store.store().tags().list().await else {
        return false;
    };
    while let Some(Ok(tag)) = tags.next().await {
        if tag.hash == hash.0 {
            return true;
        }
    }
    false
}

fn settings() -> (usize, usize, Duration) {
    let read = |name: &str, default: usize| {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    (
        read("GC_RACE_FILLER", 4000),
        read("GC_RACE_PUTS", 2000),
        Duration::from_millis(read("GC_RACE_INTERVAL_MS", 1) as u64),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn named_puts_survive_a_long_mark_phase_in_memory() {
    puts_while_marking(Kind::Memory, Put::Named).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unnamed_puts_survive_a_long_mark_phase_in_memory() {
    puts_while_marking(Kind::Memory, Put::Unnamed)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn named_puts_survive_a_long_mark_phase_on_disk() {
    puts_while_marking(Kind::Disk, Put::Named).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unnamed_puts_survive_a_long_mark_phase_on_disk() {
    puts_while_marking(Kind::Disk, Put::Unnamed).await.unwrap();
}
