mod address;
mod carrier;
mod content;
#[cfg(feature = "hidden")]
mod hidden;
mod hint;
#[cfg(feature = "p2panda")]
mod p2panda;
#[cfg(feature = "reticulum")]
mod reticulum;
mod wire;

use std::sync::{Arc, Mutex};

use muniment::MemoryBackend;
use murm_sync::sync_lane::SyncLaneError;
use murm_sync::{StreamSyncError, StreamSyncOutcome};
use stickleback::OperationProcessor;
use stickleback::edition::{
    Edition, EditionChain, EditionError, EditionId, EditionLimits, EditionOperation, EditionPolicy,
    verify_edition_chain,
};
use transport::content::ContentReader;

pub use address::{AddressHost, LogAddress, MootCollection, ReleaseAddress};
pub use carrier::{Ask, Carrier, Local, NoiseTcpAdapter, PullError, Route, TransportAdapter};
pub use content::{
    CONTENT_REQUEST, ContentAsk, ContentSession, SharedReader, lock_reader, receive_slices,
    send_slices, serve_content,
};
#[cfg(feature = "i2p")]
pub use hidden::i2p_adapter;
#[cfg(feature = "hidden")]
pub use hidden::onion_adapter;
pub use hint::{Hint, HintError};
#[cfg(feature = "p2panda")]
pub use p2panda::P2pandaAdapter;
#[cfg(feature = "reticulum")]
pub use reticulum::reticulum_adapter;
pub use wire::{
    EditionStore, HeldHead, Holder, HolderSession, NOT_HELD, Pull, RELEASE_PROTOCOL, ReadSession,
    key_alpn, names_content, release_alpn,
};

#[derive(Debug)]
pub enum Failure {
    Unreachable(String),
    NotHeld,
    Mismatch { declined: u64 },
    Invalid(EditionError),
    PinMissing,
}

#[derive(Debug)]
pub struct Attempt {
    pub carrier: &'static str,
    pub route: String,
    pub result: Result<StreamSyncOutcome, Failure>,
}

#[derive(Debug, thiserror::Error)]
pub enum ResolveError {
    #[error("governed address: verify through Gemot's reader evidence")]
    Governed {
        moot_id: [u8; 32],
        collection_id: [u8; 32],
        page: String,
    },
    #[error("no holder gave a verified log")]
    Unresolved { attempts: Vec<Attempt> },
    #[error("no holder gave the whole content")]
    NoContent { attempts: Vec<Attempt> },
}

#[derive(Debug)]
pub struct Resolved {
    pub chain: EditionChain,
    pub selected: Edition,
    pub path: String,
    pub via: (&'static str, String),
    pub attempts: Vec<Attempt>,
}

pub struct Resolver {
    carriers: Vec<Box<dyn Carrier>>,
    edition: EditionLimits,
    exhaustive: bool,
}

impl Default for Resolver {
    fn default() -> Self {
        Self::new()
    }
}

impl Resolver {
    pub fn new() -> Self {
        Self {
            carriers: Vec::new(),
            edition: EditionLimits::default(),
            exhaustive: false,
        }
    }

    #[must_use]
    pub fn with(mut self, carrier: impl Carrier + 'static) -> Self {
        self.carriers.push(Box::new(carrier));
        self
    }

    #[must_use]
    pub fn exhaustive(mut self) -> Self {
        self.exhaustive = true;
        self
    }

    pub async fn resolve(
        &self,
        address: &(impl ReleaseAddress + ?Sized),
        hints: &[Hint],
    ) -> Result<Resolved, ResolveError> {
        self.resolve_from(address, hints, &[]).await
    }

    pub async fn resolve_from(
        &self,
        address: &(impl ReleaseAddress + ?Sized),
        hints: &[Hint],
        held: &[EditionOperation],
    ) -> Result<Resolved, ResolveError> {
        let AddressHost::LogKey(key) = address.host() else {
            let parts = address
                .collection()
                .expect("governed addresses name a collection");
            return Err(ResolveError::Governed {
                moot_id: parts.moot_id,
                collection_id: parts.collection_id,
                page: parts.page,
            });
        };
        let store = EditionStore::<MemoryBackend>::new(MemoryBackend::new());
        let policy = EditionPolicy {
            only_key: Some(key),
            limits: self.edition,
        };
        let processor = OperationProcessor::new(store.clone(), policy);
        let ask = Ask { key, hints };
        let mut attempts = Vec::new();
        let mut via = None;
        for carrier in &self.carriers {
            for route in carrier.routes(&ask).await {
                let session = ReadSession {
                    key,
                    store: store.clone(),
                    processor: processor.clone(),
                    held: held.to_vec(),
                };
                let result = match carrier.pull(&route, &ask, Pull::Log(session)).await {
                    Ok(outcome) => self.judge(&store, &key, address.pin(), outcome).await,
                    Err(error) => Err(classify(error)),
                };
                let verified = result.is_ok();
                attempts.push(Attempt {
                    carrier: carrier.name(),
                    route: route.label.clone(),
                    result: result.map(|(outcome, _)| outcome),
                });
                if verified && via.is_none() {
                    via = Some((carrier.name(), route.label));
                    if !self.exhaustive {
                        return self.finish(&store, &key, address, via, attempts).await;
                    }
                }
            }
        }
        if via.is_some() {
            return self.finish(&store, &key, address, via, attempts).await;
        }
        Err(ResolveError::Unresolved { attempts })
    }

    pub async fn content(
        &self,
        key: [u8; 32],
        digest: [u8; 32],
        hints: &[Hint],
        max_bytes: u64,
    ) -> Result<Vec<u8>, ResolveError> {
        let ask = Ask { key, hints };
        let reader: SharedReader =
            Arc::new(Mutex::new(Some(ContentReader::new(digest, max_bytes))));
        let wanted = || {
            lock_reader(&reader)
                .as_ref()
                .and_then(ContentReader::wanted)
        };
        let mut attempts = Vec::new();
        for carrier in &self.carriers {
            for route in carrier.routes(&ask).await {
                loop {
                    let before = wanted();
                    let session = ContentSession::new(key, reader.clone());
                    let result = carrier.pull(&route, &ask, Pull::Content(session)).await;
                    let after = wanted();
                    let failed = result.is_err();
                    attempts.push(Attempt {
                        carrier: carrier.name(),
                        route: route.label.clone(),
                        result: result.map_err(classify),
                    });
                    if after.is_none() {
                        let bytes = lock_reader(&reader).take().and_then(ContentReader::finish);
                        return bytes.ok_or(ResolveError::NoContent { attempts });
                    }
                    if failed || after == before {
                        break;
                    }
                }
            }
        }
        Err(ResolveError::NoContent { attempts })
    }

    async fn judge(
        &self,
        store: &EditionStore,
        key: &[u8; 32],
        pin: Option<[u8; 32]>,
        outcome: StreamSyncOutcome,
    ) -> Result<(StreamSyncOutcome, EditionChain), Failure> {
        if outcome.accepted == 0 && outcome.declined > 0 {
            return Err(Failure::Mismatch {
                declined: outcome.declined,
            });
        }
        let chain = self.chain(store, key).await?;
        match pin {
            Some(pin) if chain.get(&EditionId(pin)).is_none() => Err(Failure::PinMissing),
            _ => Ok((outcome, chain)),
        }
    }

    async fn chain(&self, store: &EditionStore, key: &[u8; 32]) -> Result<EditionChain, Failure> {
        let author = stickleback::edition::VerifyingKey::from_bytes(key)
            .map_err(|error| Failure::Unreachable(error.to_string()))?;
        let held = store
            .get_log_entries(&author, &0u64, None, None)
            .await
            .map_err(|error| Failure::Unreachable(error.to_string()))?
            .ok_or(Failure::NotHeld)?;
        let operations: Vec<_> = held.into_iter().map(|(operation, _)| operation).collect();
        verify_edition_chain(key, &operations, self.edition).map_err(Failure::Invalid)
    }

    async fn finish(
        &self,
        store: &EditionStore,
        key: &[u8; 32],
        address: &(impl ReleaseAddress + ?Sized),
        via: Option<(&'static str, String)>,
        attempts: Vec<Attempt>,
    ) -> Result<Resolved, ResolveError> {
        let chain = match self.chain(store, key).await {
            Ok(chain) => chain,
            Err(_) => return Err(ResolveError::Unresolved { attempts }),
        };
        let selected = match address.pin() {
            Some(pin) => chain.get(&EditionId(pin)).cloned(),
            None => Some(chain.head().clone()),
        };
        match (selected, via) {
            (Some(selected), Some(via)) => Ok(Resolved {
                chain,
                selected,
                path: address.path().to_owned(),
                via,
                attempts,
            }),
            _ => Err(ResolveError::Unresolved { attempts }),
        }
    }
}

fn classify(error: PullError) -> Failure {
    match error {
        PullError::Lane(SyncLaneError::Sync(StreamSyncError::Protocol(message)))
            if message == NOT_HELD =>
        {
            Failure::NotHeld
        },
        other => Failure::Unreachable(other.to_string()),
    }
}
