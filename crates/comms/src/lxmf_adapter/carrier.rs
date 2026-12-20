use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::adapter::AdapterError;

pub type LxmfDestination = [u8; 16];

pub type LxmfMessageId = [u8; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LxmfCarriage {
    Packet,
    Resource,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OutgoingLxmf {
    pub destination: LxmfDestination,
    pub title: Vec<u8>,
    pub content: Vec<u8>,
    pub timestamp: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentLxmf {
    pub message_id: LxmfMessageId,
    pub carriage: LxmfCarriage,
    pub proved: bool,
    pub packed: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReceivedLxmf {
    pub message_id: LxmfMessageId,
    pub source: LxmfDestination,
    pub destination: LxmfDestination,
    pub title: Vec<u8>,
    pub content: Vec<u8>,
    pub timestamp: f64,
    pub carriage: LxmfCarriage,
    pub packed: Vec<u8>,
}

#[async_trait]
pub trait LxmfCarrier: Send + Sync {
    fn destination(&self) -> LxmfDestination;

    fn display_name(&self, _destination: &LxmfDestination) -> Option<String> {
        None
    }

    async fn send(&self, message: OutgoingLxmf) -> Result<SentLxmf, AdapterError>;

    async fn receive(&self) -> Result<ReceivedLxmf, AdapterError>;
}
