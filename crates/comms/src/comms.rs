use crate::adapter::{AdapterError, ProtocolAdapter};
use crate::model::{
    AccountId, Conversation, ConversationId, DeliveryStatus, Draft, Identity, Message, MessageId,
    ProtocolKind,
};

struct RegisteredAdapter {
    account_id: AccountId,
    adapter: Box<dyn ProtocolAdapter>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountIdentity {
    pub account_id: AccountId,
    pub identity: Identity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterFailure {
    pub account_id: AccountId,
    pub protocol: ProtocolKind,
    pub error: AdapterError,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inbox {
    pub conversations: Vec<Conversation>,
    pub failures: Vec<AdapterFailure>,
}

#[derive(Default)]
pub struct Comms {
    adapters: Vec<RegisteredAdapter>,
}

impl Comms {
    pub fn new() -> Self {
        Self {
            adapters: Vec::new(),
        }
    }

    pub fn with_adapter(mut self, adapter: Box<dyn ProtocolAdapter>) -> Self {
        let account_id = AccountId::new(adapter.identity().address);
        self.add_account(account_id, adapter);
        self
    }

    pub fn add_adapter(&mut self, adapter: Box<dyn ProtocolAdapter>) {
        let account_id = AccountId::new(adapter.identity().address);
        self.add_account(account_id, adapter);
    }

    pub fn with_account(
        mut self,
        account_id: impl Into<AccountId>,
        adapter: Box<dyn ProtocolAdapter>,
    ) -> Self {
        self.add_account(account_id, adapter);
        self
    }

    pub fn add_account(
        &mut self,
        account_id: impl Into<AccountId>,
        adapter: Box<dyn ProtocolAdapter>,
    ) {
        self.adapters.push(RegisteredAdapter {
            account_id: account_id.into(),
            adapter,
        });
    }

    pub fn identities(&self) -> Vec<Identity> {
        self.adapters
            .iter()
            .map(|registered| registered.adapter.identity())
            .collect()
    }

    pub fn account_identities(&self) -> Vec<AccountIdentity> {
        self.adapters
            .iter()
            .map(|registered| AccountIdentity {
                account_id: registered.account_id.clone(),
                identity: registered.adapter.identity(),
            })
            .collect()
    }

    pub async fn inbox(&self) -> Inbox {
        let mut conversations = Vec::new();
        let mut failures = Vec::new();
        for registered in &self.adapters {
            let adapter = registered.adapter.as_ref();
            match adapter.conversations().await {
                Ok(mut found) => {
                    let expected_protocol = adapter.protocol();
                    if found
                        .iter()
                        .any(|conversation| conversation.id.protocol != expected_protocol)
                    {
                        failures.push(AdapterFailure {
                            account_id: registered.account_id.clone(),
                            protocol: expected_protocol,
                            error: AdapterError::Backend(
                                "adapter returned a conversation for a different protocol".into(),
                            ),
                        });
                        found.retain(|conversation| conversation.id.protocol == expected_protocol);
                    }
                    for conversation in &mut found {
                        conversation.id.account_id = Some(registered.account_id.clone());
                    }
                    conversations.append(&mut found);
                },
                Err(error) => failures.push(AdapterFailure {
                    account_id: registered.account_id.clone(),
                    protocol: adapter.protocol(),
                    error,
                }),
            }
        }
        conversations.sort_by_key(|conversation| std::cmp::Reverse(conversation.last_activity_ms));
        Inbox {
            conversations,
            failures,
        }
    }

    pub async fn messages(
        &self,
        conversation: &ConversationId,
    ) -> Result<Vec<Message>, AdapterError> {
        let registered = self.adapter_for(conversation)?;
        registered
            .adapter
            .messages(&conversation.unqualified())
            .await
    }

    pub async fn send(&self, draft: &Draft) -> Result<MessageId, AdapterError> {
        let conversation = draft.conversation.as_ref().ok_or_else(|| {
            AdapterError::Unsupported("draft has no target conversation".to_string())
        })?;
        let registered = self.adapter_for(conversation)?;
        let mut native_draft = draft.clone();
        native_draft.conversation = Some(conversation.unqualified());
        registered.adapter.send(&native_draft).await
    }

    pub async fn delivery_status(
        &self,
        conversation: &ConversationId,
        message: &MessageId,
    ) -> Result<DeliveryStatus, AdapterError> {
        let registered = self.adapter_for(conversation)?;
        registered
            .adapter
            .delivery_status(&conversation.unqualified(), message)
            .await
    }

    fn adapter_for(
        &self,
        conversation: &ConversationId,
    ) -> Result<&RegisteredAdapter, AdapterError> {
        let matches = self
            .adapters
            .iter()
            .filter(|registered| registered.adapter.protocol() == conversation.protocol);
        match &conversation.account_id {
            Some(account_id) => {
                let mut owned = matches.filter(|registered| &registered.account_id == account_id);
                match (owned.next(), owned.next()) {
                    (None, _) => Err(AdapterError::UnknownAccount(account_id.0.clone())),
                    (Some(only), None) => Ok(only),
                    (Some(_), Some(_)) => {
                        Err(AdapterError::AmbiguousAccount(conversation.protocol))
                    },
                }
            },
            None => {
                let mut matches = matches;
                match (matches.next(), matches.next()) {
                    (None, _) => Err(AdapterError::Unsupported(format!(
                        "no adapter registered for {:?}",
                        conversation.protocol
                    ))),
                    (Some(only), None) => Ok(only),
                    (Some(_), Some(_)) => {
                        Err(AdapterError::AmbiguousAccount(conversation.protocol))
                    },
                }
            },
        }
    }
}
