#![cfg_attr(doctest, doc = include_str!("../tests/doctests.md"))]
#![doc(html_root_url = "https://docs.rs/comms/0.0.1")]

pub mod adapter;
pub mod comms;
pub mod model;
pub mod pane;

#[cfg(any(test, feature = "test-support"))]
pub mod in_memory;

#[cfg(feature = "misfin-adapter")]
pub mod misfin_adapter;

#[cfg(feature = "lxmf-adapter")]
pub mod lxmf_adapter;

pub use adapter::{AdapterError, ProtocolAdapter};
pub use comms::{AccountIdentity, AdapterFailure, Comms, Inbox};
pub use model::{
    AccountId, Conversation, ConversationId, DeliveryQueueReason, DeliveryStatus, Direction, Draft,
    Identity, Message, MessageBody, MessageId, ProtocolKind, misfin_correspondent,
};
pub use pane::{CommsPane, DockSide, DockState, NewMessageForm, ThreadRequest};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const STAGE: &str = "pre-alpha";

#[cfg(test)]
mod tests;
