use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use identity::Ed25519Keypair;
use muniment::{Backend, MemoryBackend, StoreError};
use murm_resolve::{Hint, Holder, LogAddress, ResolveError, Resolver};
use stickleback::edition::{
    EditionChain, EditionError, EditionLimits, EditionOperation, verify_edition_chain,
};

use crate::brought::{BROUGHT, Brought, LISTED};
use crate::content::ContentStore;
use crate::service::HolderService;

const AGREED: &str = "holder/agreed/";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retention {
    pub max_editions: usize,
    pub hold_until_ms: u64,
    pub max_content_bytes: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum HolderError {
    #[error("no agreement to hold this log")]
    NotAgreed,
    #[error("holder is at its limit of {0} logs")]
    TooManyLogs(usize),
    #[error("log has {have} editions, the agreement allows {max}")]
    OverBound { have: usize, max: usize },
    #[error("no source gave a verified chain")]
    Resolve(Box<ResolveError>),
    #[error("fetched editions conflict with the retained log: {0}")]
    Conflict(EditionError),
    #[error("retained editions do not verify: {0}")]
    Retained(EditionError),
    #[error("could not record the agreement: {0}")]
    Store(#[from] StoreError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agreement {
    pub log: [u8; 32],
    pub retention: Retention,
    pub hints: Vec<Hint>,
}

pub(crate) fn hex(bytes: &[u8; 32]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut key, byte| {
        let _ = write!(key, "{byte:02x}");
        key
    })
}

pub(crate) fn record_key(log: &[u8; 32]) -> String {
    format!("{AGREED}{}", hex(log))
}

fn recorded_log(key: &str) -> Option<[u8; 32]> {
    unhex(key.strip_prefix(AGREED)?)
}

pub(crate) fn unhex(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut log = [0u8; 32];
    for (slot, pair) in log.iter_mut().zip(hex.as_bytes().chunks(2)) {
        *slot = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(log)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Acquired {
    pub before: Option<u32>,
    pub after: u32,
    pub added: usize,
    pub via: &'static str,
    pub content: usize,
    pub content_missing: usize,
}

pub(crate) type Agreements = Arc<Mutex<BTreeMap<[u8; 32], Retention>>>;

pub(crate) fn lock(agreements: &Agreements) -> MutexGuard<'_, BTreeMap<[u8; 32], Retention>> {
    agreements
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) async fn merge<B: Backend + Clone + Send + Sync + 'static>(
    holder: &Holder<B>,
    agreements: &Agreements,
    key: [u8; 32],
    offered: &[EditionOperation],
    via: &'static str,
) -> Result<Acquired, HolderError> {
    let retention = *lock(agreements).get(&key).ok_or(HolderError::NotAgreed)?;
    let before = holder.chain(&key).await.map_err(HolderError::Retained)?;
    let mut all = before
        .as_ref()
        .map_or_else(Vec::new, |chain| chain.operations().to_vec());
    all.extend_from_slice(offered);
    let merged = verify_edition_chain(&key, &all, EditionLimits::default())
        .map_err(HolderError::Conflict)?;
    if merged.editions().len() > retention.max_editions {
        return Err(HolderError::OverBound {
            have: merged.editions().len(),
            max: retention.max_editions,
        });
    }
    let added = holder.hold(merged.operations()).await;
    Ok(Acquired {
        before: before.map(|chain| chain.head().seq_num),
        after: merged.head().seq_num,
        added,
        via,
        content: 0,
        content_missing: 0,
    })
}

pub struct HolderNode<B = MemoryBackend> {
    pub(crate) backend: B,
    pub(crate) brought: Option<Brought>,
    pub(crate) holder: Arc<Holder<B>>,
    pub(crate) content: Arc<ContentStore<B>>,
    pub(crate) agreements: Agreements,
    pub(crate) signer: Arc<Ed25519Keypair>,
    pub(crate) max_logs: usize,
}

impl<B: Backend + Clone + Send + Sync + 'static> HolderNode<B> {
    pub fn new(backend: B, signer: Ed25519Keypair, max_logs: usize) -> Self {
        Self {
            holder: Arc::new(Holder::new(backend.clone())),
            content: Arc::new(ContentStore::new(backend.clone())),
            backend,
            brought: None,
            agreements: Arc::default(),
            signer: Arc::new(signer),
            max_logs,
        }
    }

    pub fn agree(&self, key: [u8; 32], retention: Retention) -> Result<(), HolderError> {
        let mut agreements = lock(&self.agreements);
        if !agreements.contains_key(&key) && agreements.len() >= self.max_logs {
            return Err(HolderError::TooManyLogs(self.max_logs));
        }
        agreements.insert(key, retention);
        Ok(())
    }

    pub async fn settle(&self, wanted: &[Agreement]) -> Result<Vec<[u8; 32]>, HolderError> {
        if wanted.len() > self.max_logs {
            return Err(HolderError::TooManyLogs(self.max_logs));
        }
        let known = |log: &[u8; 32]| wanted.iter().any(|agreement| agreement.log == *log);
        let mut dropped = Vec::new();
        for key in self.backend.list(AGREED).await? {
            let Some(log) = recorded_log(&key).filter(|log| !known(log)) else {
                continue;
            };
            if let Some(brought) = &self.brought
                && self.backend.get(&key).await?.as_deref() == Some(&[BROUGHT])
                && brought.admit(&self.agreements, log, self.max_logs)
            {
                let chain = self.holder.chain(&log).await;
                let chain = chain.map_err(HolderError::Retained)?;
                let budget = brought.allowance.each.max_content_bytes;
                self.content.trim(&log, chain.as_ref(), budget).await?;
                continue;
            }
            self.release(&log).await;
            self.content.forget(&log).await?;
            self.backend.delete(&key).await?;
            dropped.push(log);
        }
        for agreement in wanted {
            self.backend
                .put(&record_key(&agreement.log), &[LISTED])
                .await?;
            self.agree(agreement.log, agreement.retention)?;
            let chain = self.holder.chain(&agreement.log).await;
            let chain = chain.map_err(HolderError::Retained)?;
            let budget = agreement.retention.max_content_bytes;
            self.content
                .trim(&agreement.log, chain.as_ref(), budget)
                .await?;
        }
        Ok(dropped)
    }

    pub async fn refresh(
        &self,
        resolver: &Resolver,
        agreements: &[Agreement],
        now_ms: u64,
    ) -> Vec<([u8; 32], Result<Acquired, HolderError>)> {
        self.sweep(now_ms).await;
        let mut round = Vec::new();
        for agreement in agreements {
            if agreement.hints.is_empty() || !self.is_agreed(&agreement.log) {
                continue;
            }
            let result = self
                .acquire(resolver, agreement.log, &agreement.hints)
                .await;
            round.push((agreement.log, result));
        }
        round
    }

    pub fn is_agreed(&self, key: &[u8; 32]) -> bool {
        lock(&self.agreements).contains_key(key)
    }

    pub async fn release(&self, key: &[u8; 32]) -> usize {
        lock(&self.agreements).remove(key);
        if let Some(brought) = &self.brought {
            brought.logs().remove(key);
        }
        let _ = self.content.forget(key).await;
        self.holder.forget(key).await
    }

    pub async fn sweep(&self, now_ms: u64) -> Vec<[u8; 32]> {
        let lapsed: Vec<_> = lock(&self.agreements)
            .iter()
            .filter(|(_, retention)| retention.hold_until_ms <= now_ms)
            .map(|(key, _)| *key)
            .collect();
        for key in &lapsed {
            self.release(key).await;
        }
        lapsed
    }

    pub async fn head(&self, key: &[u8; 32]) -> Result<Option<([u8; 32], u32)>, EditionError> {
        Ok(self.holder.chain(key).await?.map(|chain| {
            let head = chain.head();
            (head.id.0, head.seq_num)
        }))
    }

    pub async fn acquire(
        &self,
        resolver: &Resolver,
        key: [u8; 32],
        hints: &[Hint],
    ) -> Result<Acquired, HolderError> {
        if !self.is_agreed(&key) {
            return Err(HolderError::NotAgreed);
        }
        let held = self
            .holder
            .chain(&key)
            .await
            .map_err(HolderError::Retained)?
            .map_or_else(Vec::new, |chain| chain.operations().to_vec());
        let fetched = resolver
            .resolve_from(&LogAddress::new(key, "index.gmi"), hints, &held)
            .await
            .map_err(|error| HolderError::Resolve(Box::new(error)))?;
        let via = fetched.via.0;
        let mut acquired = merge(
            &self.holder,
            &self.agreements,
            key,
            fetched.chain.operations(),
            via,
        )
        .await?;
        (acquired.content, acquired.content_missing) = self.fill(resolver, key, hints).await?;
        Ok(acquired)
    }

    async fn fill(
        &self,
        resolver: &Resolver,
        key: [u8; 32],
        hints: &[Hint],
    ) -> Result<(usize, usize), HolderError> {
        let budget = lock(&self.agreements)
            .get(&key)
            .map_or(0, |retention| retention.max_content_bytes);
        let chain = self.holder.chain(&key).await;
        let Some(chain) = chain.map_err(HolderError::Retained)? else {
            return Ok((0, 0));
        };
        if budget == 0 {
            return Ok((0, 0));
        }
        let wanted = self.content.missing(&key, &chain).await?;
        let mut fetched = 0;
        for digest in &wanted {
            let room = self.content.room(&key, &chain, digest, budget).await?;
            if room == 0 {
                break;
            }
            if let Ok(bytes) = resolver.content(key, *digest, hints, room).await
                && self.content.keep(&key, &chain, bytes, budget).await?
            {
                fetched += 1;
            }
        }
        Ok((fetched, wanted.len() - fetched))
    }

    pub async fn chain(&self, key: &[u8; 32]) -> Result<Option<EditionChain>, EditionError> {
        self.holder.chain(key).await
    }

    pub async fn content(
        &self,
        key: &[u8; 32],
        digest: &[u8; 32],
    ) -> Result<Option<Vec<u8>>, HolderError> {
        Ok(self.content.get(key, digest).await?)
    }

    pub fn service(&self) -> HolderService<B> {
        HolderService::new(self)
    }
}
