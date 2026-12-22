#![allow(dead_code)]

use identity::Ed25519Keypair;
use muniment::MemoryBackend;
use murm_holder::{HolderNode, Replication, Retention};
use murm_resolve::{Holder, release_alpn};
use murm_sync::sync_lane::SyncLane;
use stickleback::edition::{
    ContentRef, EditionBody, EditionId, EditionKind, EditionOperation, EditionWriter, Provenance,
    SigningKey,
};
use transport::PeerID;
use transport::security::SetupLimits;

pub mod rounds;

pub fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn key(seed: u8) -> Ed25519Keypair {
    Ed25519Keypair::from_seed([seed; 32])
}

pub fn id_of(key: &Ed25519Keypair) -> PeerID {
    PeerID::from_public_key(key.public_key())
}

pub fn body(seed: u8) -> EditionBody {
    EditionBody {
        kind: EditionKind::Site,
        content: ContentRef::Snapshot {
            digest: EditionId([seed; 32]),
        },
        provenance: Provenance {
            source: "holder-test".into(),
            created_ms: u64::from(seed),
        },
        fork_of: None,
        hints: vec![],
        sealed: None,
    }
}

pub struct Publisher {
    pub signer: SigningKey,
    pub writer: EditionWriter,
    pub editions: Vec<EditionOperation>,
    pub store: Holder<MemoryBackend>,
}

impl Publisher {
    pub async fn new(editions: u8) -> Self {
        let signer = SigningKey::generate();
        let mut me = Self {
            writer: EditionWriter::new(signer.clone()),
            signer,
            editions: vec![],
            store: Holder::new(MemoryBackend::new()),
        };
        for seed in 1..=editions {
            me.publish(seed).await;
        }
        me
    }

    pub async fn publish(&mut self, seed: u8) {
        let edition = self.writer.append(&body(seed)).unwrap();
        self.store.hold(std::slice::from_ref(&edition)).await;
        self.editions.push(edition);
    }

    pub async fn publish_content(&mut self, content: &transport::content::HeldContent) {
        let mut body = body(self.editions.len() as u8);
        body.content = ContentRef::Snapshot {
            digest: EditionId(content.digest()),
        };
        let edition = self.writer.append(&body).unwrap();
        self.store.hold(std::slice::from_ref(&edition)).await;
        self.editions.push(edition);
    }

    pub fn log(&self) -> [u8; 32] {
        *self.signer.verifying_key().as_bytes()
    }

    pub fn head(&self) -> ([u8; 32], u32) {
        let last = self.editions.last().unwrap();
        (*last.hash.as_bytes(), last.header.seq_num)
    }

    pub fn replication(&self, holders: Vec<[u8; 32]>) -> Replication {
        let (head, seq) = self.head();
        Replication::new(self.log(), head, seq, holders)
    }
}

pub fn lane() -> SyncLane {
    SyncLane::new(release_alpn(), 4, SetupLimits::default())
}

pub fn forever() -> Retention {
    Retention {
        max_editions: 16,
        max_content_bytes: 64 * 1024 * 1024,
        hold_until_ms: u64::MAX,
    }
}

pub fn node(seed: u8) -> HolderNode<MemoryBackend> {
    HolderNode::new(MemoryBackend::new(), key(seed), 8)
}
