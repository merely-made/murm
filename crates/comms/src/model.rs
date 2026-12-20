use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProtocolKind {
    #[default]
    Misfin,
    CommonsChat,
    Lxmf,
    Meshtastic,
    MeshCore,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AccountId(pub String);

impl AccountId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }
}

impl From<String> for AccountId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for AccountId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub protocol: ProtocolKind,
    pub address: String,
    pub display_name: Option<String>,
}

impl Identity {
    pub fn new(protocol: ProtocolKind, address: impl Into<String>) -> Self {
        Self {
            protocol,
            address: address.into(),
            display_name: None,
        }
    }

    pub fn with_display_name(mut self, name: impl Into<String>) -> Self {
        self.display_name = Some(name.into());
        self
    }

    pub fn label(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.address)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ConversationId {
    pub protocol: ProtocolKind,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<AccountId>,
}

impl ConversationId {
    pub fn new(protocol: ProtocolKind, key: impl Into<String>) -> Self {
        Self {
            protocol,
            key: key.into(),
            account_id: None,
        }
    }

    pub fn for_account(
        protocol: ProtocolKind,
        account_id: impl Into<AccountId>,
        key: impl Into<String>,
    ) -> Self {
        Self {
            protocol,
            key: key.into(),
            account_id: Some(account_id.into()),
        }
    }

    pub fn with_account_id(mut self, account_id: impl Into<AccountId>) -> Self {
        self.account_id = Some(account_id.into());
        self
    }

    pub(crate) fn unqualified(&self) -> Self {
        Self {
            protocol: self.protocol,
            key: self.key.clone(),
            account_id: None,
        }
    }
}

pub fn misfin_correspondent(address: &str) -> Option<&str> {
    let (scheme, rest) = address.split_once("://")?;
    let correspondent = rest.trim_end_matches('/');
    let (mailbox, host) = correspondent.split_once('@')?;
    (scheme.eq_ignore_ascii_case("misfin")
        && !mailbox.is_empty()
        && !host.is_empty()
        && !correspondent.contains(['/', '?', '#']))
    .then_some(correspondent)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MessageId(pub String);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Direction {
    Incoming,
    Outgoing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeliveryQueueReason {
    Offline,
    ReadyForCarriage,
    WaitingForPeer,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeliveryStatus {
    #[default]
    Unknown,
    Queued(DeliveryQueueReason),
    HandedToRadio,
    AcceptedByPropagationNode,
    FetchedFromPropagationNode,
    ReceivedDirect,
    Cancelled,
    Failed { detail: String },
    ReceivedByRadio,
    ProtocolAcknowledged,
}

impl DeliveryStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Unknown => "delivery unknown",
            Self::Queued(DeliveryQueueReason::Offline) => "offline, queued",
            Self::Queued(DeliveryQueueReason::ReadyForCarriage) => "queued for station",
            Self::Queued(DeliveryQueueReason::WaitingForPeer) => "queued, waiting for peer",
            Self::HandedToRadio => "handed to radio",
            Self::AcceptedByPropagationNode => "accepted by propagation node",
            Self::FetchedFromPropagationNode => "fetched from propagation node",
            Self::ReceivedDirect => "received directly",
            Self::Cancelled => "cancelled",
            Self::Failed { .. } => "failed",
            Self::ReceivedByRadio => "received by radio",
            Self::ProtocolAcknowledged => "protocol acknowledgment observed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageBody {
    Gemtext(String),
    PlainText(String),
}

impl MessageBody {
    pub fn text(&self) -> &str {
        match self {
            MessageBody::Gemtext(text) | MessageBody::PlainText(text) => text,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: MessageId,
    pub author: Identity,
    pub body: MessageBody,
    pub subject: Option<String>,
    pub timestamp_ms: Option<u64>,
    pub direction: Direction,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conversation {
    pub id: ConversationId,
    pub title: String,
    pub participants: Vec<Identity>,
    pub last_activity_ms: Option<u64>,
    pub unread: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    pub conversation: Option<ConversationId>,
    pub body: String,
    pub subject: Option<String>,
}

impl Draft {
    pub fn reply_to(conversation: ConversationId) -> Self {
        Self {
            conversation: Some(conversation),
            body: String::new(),
            subject: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.body.trim().is_empty()
    }
}
