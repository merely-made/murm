// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Peers, keys and a lane shared by the lane tests: two in-process peers
//! holding different halves of one log set.

#![allow(dead_code)]

#[cfg(feature = "reticulum")]
pub mod radio;

use std::collections::HashSet;
use std::time::Duration;

use identity::Ed25519Keypair;
use muniment::MemoryBackend;
use murm_sync::sync_lane::{SyncLane, SyncLaneError};
use murm_sync::{LiveSender, StreamSession, StreamSync, StreamSyncOutcome, processor_accept};
use p2panda_core::{Body, Hash, Header, Operation, SigningKey, Topic, VerifyingKey};
use stickleback::{
    Admission, MunimentStore, OperationPolicy, OperationProcessor, Reject, StoreTarget,
};
use transport::security::SetupLimits;
use transport::{Alpn, PeerID};

pub type Store = MunimentStore<MemoryBackend, ()>;

pub const PROTOCOL: &str = "mere/release-sync/v1";

#[derive(Clone)]
pub struct Policy {
    topic: Topic,
    authors: HashSet<VerifyingKey>,
}

impl OperationPolicy<()> for Policy {
    type LogId = u64;

    fn admit(&self, operation: &Operation<()>) -> Result<Admission<u64>, Reject> {
        if !self.authors.contains(&operation.header.verifying_key) {
            return Err(Reject::new("author", "not a releaser"));
        }
        Ok(Admission::keep(StoreTarget::new(self.topic.clone(), 0)))
    }
}

pub struct Peer {
    pub topic: Topic,
    pub store: Store,
    pub processor: OperationProcessor<MemoryBackend, (), Policy>,
}

impl Peer {
    pub fn new(topic: &Topic, authors: &[&SigningKey]) -> Self {
        let store = Store::new(MemoryBackend::new());
        let policy = Policy {
            topic: topic.clone(),
            authors: authors.iter().map(|key| key.verifying_key()).collect(),
        };
        Self {
            topic: topic.clone(),
            processor: OperationProcessor::new(store.clone(), policy),
            store,
        }
    }

    /// Write `count` operations to `key`'s log, returning the last one's hash.
    pub async fn author(&self, key: &SigningKey, count: u32) -> Option<Hash> {
        let mut backlink: Option<Hash> = None;
        for seq in 0..count {
            backlink = Some(self.write(key, seq, backlink).await.hash);
        }
        backlink
    }

    /// Store one operation in `key`'s log and return it.
    pub async fn write(&self, key: &SigningKey, seq: u32, backlink: Option<Hash>) -> Operation<()> {
        let payload = format!("release {seq}");
        let header = Header::<()>::builder()
            .body(payload.as_bytes())
            .seq_num(seq)
            .backlink(backlink)
            .build(key, ());
        let op = Operation {
            hash: header.hash(),
            header,
            body: Some(Body::from_bytes(payload.as_bytes())),
        };
        self.store
            .insert_indexed_operation(&self.topic, &op, &0u64)
            .await
            .unwrap();
        op
    }

    /// A session that stays live after catch-up, and its handle.
    pub fn live_session(&self) -> (impl StreamSession, LiveSender<()>) {
        StreamSync::<_, u64, (), _>::new(
            self.topic.clone(),
            self.store.clone(),
            processor_accept(self.processor.clone()),
        )
        .live()
    }

    pub fn session(&self) -> impl StreamSession {
        StreamSync::<_, u64, (), _>::new(
            self.topic.clone(),
            self.store.clone(),
            processor_accept(self.processor.clone()),
        )
    }

    pub async fn count(&self) -> usize {
        self.store.operation_count().await.unwrap()
    }
}

/// Two peers, each holding operations the other lacks.
pub async fn halves() -> (Peer, Peer) {
    let topic = Topic::random();
    let (ada, bea) = (SigningKey::generate(), SigningKey::generate());
    let (left, right) = (
        Peer::new(&topic, &[&ada, &bea]),
        Peer::new(&topic, &[&ada, &bea]),
    );
    left.author(&ada, 3).await;
    right.author(&bea, 2).await;
    (left, right)
}

pub async fn converged(left: &Peer, right: &Peer) {
    assert_eq!(left.count().await, 5);
    assert_eq!(right.count().await, 5);
}

pub fn lane() -> SyncLane {
    SyncLane::new(Alpn::new(PROTOCOL), 4, SetupLimits::default())
}

pub fn key(seed: u8) -> Ed25519Keypair {
    Ed25519Keypair::from_seed([seed; 32])
}

pub fn id_of(key: &Ed25519Keypair) -> PeerID {
    PeerID::from_public_key(key.public_key())
}

pub fn done(outcome: Result<StreamSyncOutcome, SyncLaneError>) -> StreamSyncOutcome {
    outcome.expect("lane session")
}

/// The `accept` a joined space drains into: `peer`'s processor, counting
/// what it inserts.
pub fn accept(
    peer: &Peer,
) -> impl FnMut(Operation<()>) -> std::pin::Pin<Box<dyn Future<Output = bool> + Send>> + Send + 'static
{
    let processor = peer.processor.clone();
    move |operation| {
        let processor = processor.clone();
        Box::pin(async move {
            processor
                .process(&operation)
                .await
                .is_ok_and(|outcome| outcome.inserted())
        })
    }
}

/// Wait until every peer in `peers` holds `count` operations.
pub async fn wait_for(peers: &[&Peer], count: usize, what: &str) {
    tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            let mut all = true;
            for peer in peers {
                all &= peer.count().await == count;
            }
            if all {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what} timed out"));
}
