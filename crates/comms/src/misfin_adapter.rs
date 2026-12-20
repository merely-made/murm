use async_trait::async_trait;

use misfin::{MailboxStore, ReceivedMessage, parse_gemmail};

use crate::adapter::{AdapterError, ProtocolAdapter};
use crate::model::{
    Conversation, ConversationId, Direction, Draft, Identity, Message, MessageBody, MessageId,
    ProtocolKind,
};

pub struct MisfinAdapter {
    identity: Identity,
    mailbox: String,
    store: MailboxStore,
}

impl MisfinAdapter {
    pub fn new(identity: Identity, mailbox: impl Into<String>, store: MailboxStore) -> Self {
        Self {
            identity,
            mailbox: mailbox.into(),
            store,
        }
    }

    fn all_mail(&self) -> Result<Vec<ReceivedMessage>, AdapterError> {
        self.store
            .list(&self.mailbox)
            .map_err(|error| AdapterError::Backend(error.to_string()))
    }
}

fn correspondent_key(message: &ReceivedMessage) -> String {
    message
        .sender_address
        .clone()
        .unwrap_or_else(|| message.sender_fingerprint.clone())
}

fn received_to_message(message: &ReceivedMessage) -> Message {
    let gemmail = parse_gemmail(&message.body);
    let display_name = gemmail.sender.and_then(|sender| sender.blurb);
    let mut author = Identity::new(ProtocolKind::Misfin, correspondent_key(message));
    author.display_name = display_name;
    Message {
        id: MessageId(message.seq.to_string()),
        author,
        body: MessageBody::Gemtext(gemmail.body),
        subject: gemmail.subject,
        timestamp_ms: Some(message.received_at.saturating_mul(1_000)),
        direction: Direction::Incoming,
    }
}

#[async_trait]
impl ProtocolAdapter for MisfinAdapter {
    fn protocol(&self) -> ProtocolKind {
        ProtocolKind::Misfin
    }

    fn identity(&self) -> Identity {
        self.identity.clone()
    }

    async fn conversations(&self) -> Result<Vec<Conversation>, AdapterError> {
        let mut conversations: Vec<Conversation> = Vec::new();
        for message in self.all_mail()? {
            let key = correspondent_key(&message);
            let activity = message.received_at.saturating_mul(1_000);
            if let Some(existing) = conversations.iter_mut().find(|c| c.id.key == key) {
                existing.unread += 1;
                existing.last_activity_ms = existing.last_activity_ms.max(Some(activity));
            } else {
                let author = received_to_message(&message).author;
                conversations.push(Conversation {
                    id: ConversationId::new(ProtocolKind::Misfin, key),
                    title: author.label().to_string(),
                    participants: vec![author],
                    last_activity_ms: Some(activity),
                    unread: 1,
                });
            }
        }
        conversations.sort_by(|a, b| b.last_activity_ms.cmp(&a.last_activity_ms));
        Ok(conversations)
    }

    async fn messages(&self, conversation: &ConversationId) -> Result<Vec<Message>, AdapterError> {
        let mut messages: Vec<Message> = self
            .all_mail()?
            .iter()
            .filter(|message| correspondent_key(message) == conversation.key)
            .map(received_to_message)
            .collect();
        if messages.is_empty() {
            return Err(AdapterError::NotFound);
        }
        messages.sort_by_key(|message| message.timestamp_ms);
        Ok(messages)
    }

    async fn send(&self, _draft: &Draft) -> Result<MessageId, AdapterError> {
        Err(AdapterError::Unsupported(
            "misfin sending rides errand + a vault identity; wired in the pane".to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use misfin::{MisfinAddress, MisfinSender};

    fn me() -> Identity {
        Identity::new(ProtocolKind::Misfin, "mark@example.test")
    }

    fn addr(spec: &str) -> MisfinAddress {
        MisfinAddress::parse(spec).unwrap()
    }

    fn populated_store() -> MailboxStore {
        let store = MailboxStore::in_memory().unwrap();
        let mark = addr("mark@example.test");
        let ana = MisfinSender {
            address: addr("ana@example.test"),
            blurb: Some("Ana".to_string()),
        };
        store
            .store(
                &mark,
                "fp-ana",
                Some(&ana),
                "< ana@example.test Ana\n# Hi\n\nFirst note.",
                1_000,
            )
            .unwrap();
        store
            .store(
                &mark,
                "fp-ana",
                Some(&ana),
                "< ana@example.test Ana\nSecond note.",
                3_000,
            )
            .unwrap();
        store
            .store(&mark, "fp-anon", None, "anon hello", 2_000)
            .unwrap();
        store
    }

    fn adapter() -> MisfinAdapter {
        MisfinAdapter::new(me(), "mark@example.test", populated_store())
    }

    #[tokio::test]
    async fn conversations_group_by_correspondent() {
        let conversations = adapter().conversations().await.unwrap();
        assert_eq!(conversations.len(), 2);
        assert_eq!(conversations[0].id.key, "ana@example.test");
        assert_eq!(conversations[0].title, "Ana");
        assert_eq!(conversations[0].unread, 2);
        assert_eq!(conversations[1].id.key, "fp-anon");
        assert_eq!(conversations[1].title, "fp-anon");
        assert_eq!(conversations[1].unread, 1);
    }

    #[tokio::test]
    async fn messages_for_a_correspondent_parse_subject_and_body() {
        let messages = adapter()
            .messages(&ConversationId::new(
                ProtocolKind::Misfin,
                "ana@example.test",
            ))
            .await
            .unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].subject.as_deref(), Some("Hi"));
        assert!(matches!(messages[0].body, MessageBody::Gemtext(_)));
        assert_eq!(messages[0].direction, Direction::Incoming);
        assert_eq!(messages[0].timestamp_ms, Some(1_000_000));
        assert_eq!(messages[0].author.display_name.as_deref(), Some("Ana"));
    }

    #[tokio::test]
    async fn unknown_correspondent_is_not_found() {
        let result = adapter()
            .messages(&ConversationId::new(ProtocolKind::Misfin, "nobody@nowhere"))
            .await;
        assert_eq!(result, Err(AdapterError::NotFound));
    }

    #[tokio::test]
    async fn sending_is_unsupported_for_now() {
        let result = adapter().send(&Draft::default()).await;
        assert!(matches!(result, Err(AdapterError::Unsupported(_))));
    }
}
