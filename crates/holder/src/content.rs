use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use muniment::{Backend, StoreError};
use stickleback::edition::EditionChain;
use transport::content::{ContentReader, HeldContent};

use crate::node::hex;

const CONTENT: &str = "holder/content/";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Kept {
    digest: [u8; 32],
    size: u64,
}

fn log_prefix(log: &[u8; 32]) -> String {
    format!("{CONTENT}{}/", hex(log))
}

fn content_key(log: &[u8; 32], kept: Kept) -> String {
    format!("{}{}/{}", log_prefix(log), hex(&kept.digest), kept.size)
}

fn newest_first(chain: &EditionChain) -> Vec<[u8; 32]> {
    let mut digests = Vec::new();
    for edition in chain.editions().iter().rev() {
        let digest = edition.body.content.digest();
        if !digests.contains(&digest) {
            digests.push(digest);
        }
    }
    digests
}

fn fitting(chain: &EditionChain, held: &[Kept], budget: u64) -> Vec<Kept> {
    let mut left = budget;
    newest_first(chain)
        .iter()
        .filter_map(|digest| held.iter().find(|kept| kept.digest == *digest))
        .take_while(|kept| {
            let fits = kept.size <= left;
            left = left.saturating_sub(kept.size);
            fits
        })
        .copied()
        .collect()
}

pub(crate) struct ContentStore<B> {
    backend: B,
    turn: tokio::sync::Mutex<()>,
    partial: Mutex<BTreeMap<[u8; 32], ContentReader>>,
}

impl<B: Backend> ContentStore<B> {
    pub(crate) fn new(backend: B) -> Self {
        Self {
            backend,
            turn: tokio::sync::Mutex::new(()),
            partial: Mutex::default(),
        }
    }

    fn partials(&self) -> MutexGuard<'_, BTreeMap<[u8; 32], ContentReader>> {
        self.partial.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn take_partial(&self, log: &[u8; 32], digest: [u8; 32], max: u64) -> ContentReader {
        self.partials()
            .remove(log)
            .filter(|reader| *reader.digest() == digest)
            .unwrap_or_else(|| ContentReader::new(digest, max))
    }

    pub(crate) fn put_partial(&self, log: [u8; 32], reader: ContentReader) {
        self.partials().insert(log, reader);
    }

    async fn kept(&self, log: &[u8; 32]) -> Result<Vec<Kept>, StoreError> {
        let prefix = log_prefix(log);
        let keys = self.backend.list(&prefix).await?;
        Ok(keys
            .iter()
            .filter_map(|key| {
                let (digest, size) = key.strip_prefix(&prefix)?.split_once('/')?;
                Some(Kept {
                    digest: crate::node::unhex(digest)?,
                    size: size.parse().ok()?,
                })
            })
            .collect())
    }

    pub(crate) async fn size(&self, log: &[u8; 32]) -> Result<u64, StoreError> {
        Ok(self.kept(log).await?.iter().map(|kept| kept.size).sum())
    }

    pub(crate) async fn has(&self, log: &[u8; 32], digest: &[u8; 32]) -> Result<bool, StoreError> {
        let kept = self.kept(log).await?;
        Ok(kept.iter().any(|kept| kept.digest == *digest))
    }

    pub(crate) async fn get(
        &self,
        log: &[u8; 32],
        digest: &[u8; 32],
    ) -> Result<Option<Vec<u8>>, StoreError> {
        let kept = self.kept(log).await?;
        let Some(kept) = kept.into_iter().find(|kept| kept.digest == *digest) else {
            return Ok(None);
        };
        self.backend.get(&content_key(log, kept)).await
    }

    pub(crate) async fn room(
        &self,
        log: &[u8; 32],
        chain: &EditionChain,
        digest: &[u8; 32],
        budget: u64,
    ) -> Result<u64, StoreError> {
        let order = newest_first(chain);
        let Some(at) = order.iter().position(|known| known == digest) else {
            return Ok(0);
        };
        let newer: u64 = self
            .kept(log)
            .await?
            .iter()
            .filter(|kept| order[..at].contains(&kept.digest))
            .map(|kept| kept.size)
            .sum();
        Ok(budget.saturating_sub(newer))
    }

    pub(crate) async fn missing(
        &self,
        log: &[u8; 32],
        chain: &EditionChain,
    ) -> Result<Vec<[u8; 32]>, StoreError> {
        let kept = self.kept(log).await?;
        let mut digests = newest_first(chain);
        digests.retain(|digest| !kept.iter().any(|kept| kept.digest == *digest));
        Ok(digests)
    }

    pub(crate) async fn keep(
        &self,
        log: &[u8; 32],
        chain: &EditionChain,
        bytes: Vec<u8>,
        budget: u64,
    ) -> Result<bool, StoreError> {
        let new = Kept {
            digest: HeldContent::new(bytes.as_slice()).digest(),
            size: bytes.len() as u64,
        };
        let _turn = self.turn.lock().await;
        let mut held = self.kept(log).await?;
        if held.contains(&new) {
            return Ok(true);
        }
        held.push(new);
        let fits = fitting(chain, &held, budget);
        if !fits.contains(&new) {
            return Ok(false);
        }
        self.drop_outside(log, &held, &fits).await?;
        self.backend.put(&content_key(log, new), &bytes).await?;
        Ok(true)
    }

    pub(crate) async fn trim(
        &self,
        log: &[u8; 32],
        chain: Option<&EditionChain>,
        budget: u64,
    ) -> Result<(), StoreError> {
        let _turn = self.turn.lock().await;
        let held = self.kept(log).await?;
        let fits = chain.map_or_else(Vec::new, |chain| fitting(chain, &held, budget));
        self.drop_outside(log, &held, &fits).await
    }

    async fn drop_outside(
        &self,
        log: &[u8; 32],
        held: &[Kept],
        fits: &[Kept],
    ) -> Result<(), StoreError> {
        for kept in held.iter().filter(|kept| !fits.contains(kept)) {
            self.backend.delete(&content_key(log, *kept)).await?;
        }
        Ok(())
    }

    pub(crate) async fn forget(&self, log: &[u8; 32]) -> Result<(), StoreError> {
        self.partials().remove(log);
        self.trim(log, None, 0).await
    }
}
