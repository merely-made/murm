use async_trait::async_trait;

use crate::model::{
    Conversation, ConversationId, DeliveryStatus, Draft, Identity, Message, MessageId, ProtocolKind,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdapterError {
    Backend(String),
    NotFound,
    Unsupported(String),
    UnknownAccount(String),
    AmbiguousAccount(ProtocolKind),
}

impl std::fmt::Display for AdapterError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AdapterError::Backend(message) => write!(formatter, "comms backend error: {message}"),
            AdapterError::NotFound => write!(formatter, "comms target not found"),
            AdapterError::Unsupported(message) => {
                write!(formatter, "comms operation unsupported: {message}")
            },
            AdapterError::UnknownAccount(account) => {
                write!(formatter, "comms account not registered: {account}")
            },
            AdapterError::AmbiguousAccount(protocol) => write!(
                formatter,
                "comms conversation for {protocol:?} does not identify one registered account"
            ),
        }
    }
}

impl std::error::Error for AdapterError {}

#[async_trait]
pub trait ProtocolAdapter: Send + Sync {
    fn protocol(&self) -> ProtocolKind;

    fn identity(&self) -> Identity;

    async fn conversations(&self) -> Result<Vec<Conversation>, AdapterError>;

    async fn messages(&self, conversation: &ConversationId) -> Result<Vec<Message>, AdapterError>;

    async fn send(&self, draft: &Draft) -> Result<MessageId, AdapterError>;

    async fn delivery_status(
        &self,
        conversation: &ConversationId,
        message: &MessageId,
    ) -> Result<DeliveryStatus, AdapterError> {
        self.messages(conversation)
            .await?
            .iter()
            .any(|found| &found.id == message)
            .then_some(DeliveryStatus::Unknown)
            .ok_or(AdapterError::NotFound)
    }
}
