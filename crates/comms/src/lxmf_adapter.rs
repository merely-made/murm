mod carrier;
mod history;
mod outrider_carrier;
#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;

pub use carrier::{
    LxmfCarriage, LxmfCarrier, LxmfDestination, LxmfMessageId, OutgoingLxmf, ReceivedLxmf, SentLxmf,
};
pub use history::{LxmfDelivery, LxmfHistory, LxmfRecord, MemoryLxmfHistory};
pub use outrider_carrier::{OutriderCarrier, OutriderOptions};

use crate::adapter::{AdapterError, ProtocolAdapter};
use crate::model::{
    Conversation, ConversationId, DeliveryStatus, Direction, Draft, Identity, Message, MessageBody,
    MessageId, ProtocolKind,
};

#[derive(Clone)]
pub struct LxmfAdapter {
    carrier: Arc<dyn LxmfCarrier>,
    history: Arc<dyn LxmfHistory>,
}

impl LxmfAdapter {
    pub fn new(carrier: Arc<dyn LxmfCarrier>, history: Arc<dyn LxmfHistory>) -> Self {
        Self { carrier, history }
    }

    pub fn conversation_id(destination: &LxmfDestination) -> ConversationId {
        ConversationId::new(ProtocolKind::Lxmf, hex(destination))
    }

    pub async fn receive_one(&self) -> Result<Option<MessageId>, AdapterError> {
        let received = self.carrier.receive().await?;
        if received.destination != self.carrier.destination() {
            return Ok(None);
        }
        let id = MessageId(hex(&received.message_id));
        let recorded = self.history.record(LxmfRecord {
            message_id: received.message_id,
            correspondent: received.source,
            direction: Direction::Incoming,
            title: received.title,
            content: received.content,
            timestamp: received.timestamp,
            recorded_unix_ms: now_unix_ms(),
            carriage: received.carriage,
            delivery: LxmfDelivery::Received,
            packed: received.packed,
        })?;
        Ok(recorded.then_some(id))
    }

    pub async fn serve(&self) -> AdapterError {
        loop {
            if let Err(error) = self.receive_one().await {
                return error;
            }
        }
    }

    fn identity_for(&self, destination: &LxmfDestination) -> Identity {
        let mut identity = Identity::new(ProtocolKind::Lxmf, hex(destination));
        identity.display_name = self.carrier.display_name(destination);
        identity
    }

    fn records_with(
        &self,
        conversation: &ConversationId,
    ) -> Result<(LxmfDestination, Vec<LxmfRecord>), AdapterError> {
        let correspondent = correspondent(conversation).ok_or(AdapterError::NotFound)?;
        let records = self
            .history
            .records()?
            .into_iter()
            .filter(|record| record.correspondent == correspondent)
            .collect();
        Ok((correspondent, records))
    }

    fn message(&self, record: &LxmfRecord) -> Message {
        let author = match record.direction {
            Direction::Incoming => self.identity_for(&record.correspondent),
            Direction::Outgoing => self.identity(),
        };
        Message {
            id: MessageId(hex(&record.message_id)),
            author,
            body: MessageBody::PlainText(String::from_utf8_lossy(&record.content).into_owned()),
            subject: (!record.title.is_empty())
                .then(|| String::from_utf8_lossy(&record.title).into_owned()),
            timestamp_ms: unix_ms(record.timestamp),
            direction: record.direction,
        }
    }
}

#[async_trait]
impl ProtocolAdapter for LxmfAdapter {
    fn protocol(&self) -> ProtocolKind {
        ProtocolKind::Lxmf
    }

    fn identity(&self) -> Identity {
        self.identity_for(&self.carrier.destination())
    }

    async fn conversations(&self) -> Result<Vec<Conversation>, AdapterError> {
        let mut conversations: Vec<Conversation> = Vec::new();
        for record in self.history.records()? {
            let id = Self::conversation_id(&record.correspondent);
            let activity = Some(record.recorded_unix_ms);
            if let Some(existing) = conversations.iter_mut().find(|found| found.id == id) {
                existing.last_activity_ms = existing.last_activity_ms.max(activity);
                continue;
            }
            let correspondent = self.identity_for(&record.correspondent);
            conversations.push(Conversation {
                id,
                title: correspondent.label().to_owned(),
                participants: vec![correspondent],
                last_activity_ms: activity,
                unread: 0,
            });
        }
        conversations.sort_by_key(|conversation| std::cmp::Reverse(conversation.last_activity_ms));
        Ok(conversations)
    }

    async fn messages(&self, conversation: &ConversationId) -> Result<Vec<Message>, AdapterError> {
        let (_, records) = self.records_with(conversation)?;
        if records.is_empty() {
            return Err(AdapterError::NotFound);
        }
        Ok(records.iter().map(|record| self.message(record)).collect())
    }

    async fn send(&self, draft: &Draft) -> Result<MessageId, AdapterError> {
        let conversation = draft.conversation.as_ref().ok_or(AdapterError::NotFound)?;
        let destination = correspondent(conversation).ok_or(AdapterError::NotFound)?;
        if draft.is_empty() {
            return Err(AdapterError::Unsupported(
                "an empty LXMF message is not sent".into(),
            ));
        }
        let title = draft.subject.clone().unwrap_or_default().into_bytes();
        let content = draft.body.clone().into_bytes();
        let timestamp = now_unix_seconds();
        let sent = self
            .carrier
            .send(OutgoingLxmf {
                destination,
                title: title.clone(),
                content: content.clone(),
                timestamp,
            })
            .await?;
        self.history.record(LxmfRecord {
            message_id: sent.message_id,
            correspondent: destination,
            direction: Direction::Outgoing,
            title,
            content,
            timestamp,
            recorded_unix_ms: now_unix_ms(),
            carriage: sent.carriage,
            delivery: if sent.proved {
                LxmfDelivery::Proved
            } else {
                LxmfDelivery::Unproved
            },
            packed: sent.packed,
        })?;
        Ok(MessageId(hex(&sent.message_id)))
    }

    async fn delivery_status(
        &self,
        conversation: &ConversationId,
        message: &MessageId,
    ) -> Result<DeliveryStatus, AdapterError> {
        let (_, records) = self.records_with(conversation)?;
        let record = records
            .iter()
            .find(|record| hex(&record.message_id) == message.0)
            .ok_or(AdapterError::NotFound)?;
        Ok(match record.delivery {
            LxmfDelivery::Received => DeliveryStatus::ReceivedDirect,
            LxmfDelivery::Proved => DeliveryStatus::ProtocolAcknowledged,
            LxmfDelivery::Unproved => DeliveryStatus::Unknown,
        })
    }
}

fn correspondent(conversation: &ConversationId) -> Option<LxmfDestination> {
    if conversation.protocol != ProtocolKind::Lxmf {
        return None;
    }
    let key = conversation.key.as_bytes();
    if key.len() != 32 {
        return None;
    }
    let mut destination = [0_u8; 16];
    let (pairs, _) = key.as_chunks::<2>();
    for (byte, [high, low]) in destination.iter_mut().zip(pairs) {
        *byte = nibble(*high)? << 4 | nibble(*low)?;
    }
    Some(destination)
}

fn nibble(digit: u8) -> Option<u8> {
    char::from(digit)
        .to_digit(16)
        .and_then(|value| u8::try_from(value).ok())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unix_ms(seconds: f64) -> Option<u64> {
    (seconds.is_finite() && seconds >= 0.0).then_some((seconds * 1_000.0) as u64)
}

fn now_unix_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}
