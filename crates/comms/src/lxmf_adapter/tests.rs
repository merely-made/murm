// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The adapter over a scripted carrier: conversations, statuses and keys.

use std::collections::VecDeque;
use std::sync::Mutex;

use super::*;
use crate::Comms;
use crate::model::AccountId;

const ME: LxmfDestination = [0xaa; 16];
const BO: LxmfDestination = [0xb0; 16];
const CY: LxmfDestination = [0xc5; 16];

/// A carrier that yields what it was given and answers each send as told.
struct Scripted {
    inbound: Mutex<VecDeque<ReceivedLxmf>>,
    proved: Option<bool>,
    sent: Mutex<Vec<OutgoingLxmf>>,
}

impl Scripted {
    /// `proved`: `Some` answers each send with that proof, `None` fails it.
    fn new(proved: Option<bool>, inbound: Vec<ReceivedLxmf>) -> Arc<Self> {
        Arc::new(Self {
            inbound: Mutex::new(inbound.into()),
            proved,
            sent: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl LxmfCarrier for Scripted {
    fn destination(&self) -> LxmfDestination {
        ME
    }

    fn display_name(&self, destination: &LxmfDestination) -> Option<String> {
        (destination == &BO).then(|| "Bo".to_owned())
    }

    async fn send(&self, message: OutgoingLxmf) -> Result<SentLxmf, AdapterError> {
        let proved = self
            .proved
            .ok_or_else(|| AdapterError::Backend("no link".into()))?;
        let mut sent = self.sent.lock().unwrap();
        sent.push(message);
        Ok(SentLxmf {
            message_id: [u8::try_from(sent.len()).unwrap(); 32],
            carriage: LxmfCarriage::Packet,
            proved,
            packed: vec![1, 2, 3],
        })
    }

    async fn receive(&self) -> Result<ReceivedLxmf, AdapterError> {
        self.inbound
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| AdapterError::Backend("stopped".into()))
    }
}

fn arrival(id: u8, source: LxmfDestination, title: &str, content: &str) -> ReceivedLxmf {
    ReceivedLxmf {
        message_id: [id; 32],
        source,
        destination: ME,
        title: title.into(),
        content: content.into(),
        timestamp: 1_765_000_000.25,
        carriage: LxmfCarriage::Resource,
        packed: vec![id],
    }
}

fn adapter(carrier: Arc<Scripted>) -> (LxmfAdapter, Arc<MemoryLxmfHistory>) {
    let history = Arc::new(MemoryLxmfHistory::new());
    (LxmfAdapter::new(carrier, history.clone()), history)
}

fn draft_to(destination: &LxmfDestination, subject: Option<&str>, body: &str) -> Draft {
    let mut draft = Draft::reply_to(LxmfAdapter::conversation_id(destination));
    draft.subject = subject.map(str::to_owned);
    draft.body = body.to_owned();
    draft
}

#[tokio::test]
async fn a_proved_send_is_recorded_as_a_protocol_acknowledgment() {
    let carrier = Scripted::new(Some(true), Vec::new());
    let (adapter, history) = adapter(carrier.clone());
    let conversation = LxmfAdapter::conversation_id(&BO);
    assert_eq!(conversation.key, "b0".repeat(16));

    let id = adapter
        .send(&draft_to(&BO, Some("Hi"), "first note"))
        .await
        .unwrap();
    let sent = carrier.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].destination, BO);
    assert_eq!(sent[0].title, b"Hi");
    assert_eq!(sent[0].content, b"first note");

    let messages = adapter.messages(&conversation).await.unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].id, id);
    assert_eq!(messages[0].direction, Direction::Outgoing);
    assert_eq!(messages[0].subject.as_deref(), Some("Hi"));
    assert_eq!(
        messages[0].body,
        MessageBody::PlainText("first note".into())
    );
    assert_eq!(messages[0].author, adapter.identity());
    assert_eq!(
        adapter.delivery_status(&conversation, &id).await,
        Ok(DeliveryStatus::ProtocolAcknowledged)
    );
    let records = history.records().unwrap();
    assert_eq!(records[0].delivery, LxmfDelivery::Proved);
    assert_eq!(records[0].packed, vec![1, 2, 3]);
}

#[tokio::test]
async fn an_unproved_send_is_unknown_and_never_delivered() {
    let (adapter, _) = adapter(Scripted::new(Some(false), Vec::new()));
    let id = adapter.send(&draft_to(&BO, None, "carried")).await.unwrap();
    let status = adapter
        .delivery_status(&LxmfAdapter::conversation_id(&BO), &id)
        .await;
    assert_eq!(status, Ok(DeliveryStatus::Unknown));
}

#[tokio::test]
async fn a_failed_send_records_nothing() {
    let (adapter, history) = adapter(Scripted::new(None, Vec::new()));
    let result = adapter.send(&draft_to(&BO, None, "lost")).await;
    assert!(matches!(result, Err(AdapterError::Backend(_))));
    assert!(history.records().unwrap().is_empty());
    let messages = adapter.messages(&LxmfAdapter::conversation_id(&BO)).await;
    assert_eq!(messages, Err(AdapterError::NotFound));
}

#[tokio::test]
async fn received_messages_group_by_correspondent_and_record_once() {
    let carrier = Scripted::new(
        Some(true),
        vec![
            arrival(1, BO, "", "from Bo"),
            arrival(2, CY, "Re", "from Cy"),
            arrival(1, BO, "", "from Bo"),
        ],
    );
    let (adapter, history) = adapter(carrier);
    assert!(adapter.receive_one().await.unwrap().is_some());
    assert!(adapter.receive_one().await.unwrap().is_some());
    assert_eq!(adapter.receive_one().await, Ok(None));
    assert!(matches!(adapter.serve().await, AdapterError::Backend(_)));
    assert_eq!(history.records().unwrap().len(), 2);

    let conversations = adapter.conversations().await.unwrap();
    assert_eq!(conversations.len(), 2);
    let bo = conversations
        .iter()
        .find(|conversation| conversation.id == LxmfAdapter::conversation_id(&BO))
        .unwrap();
    assert_eq!(bo.title, "Bo");
    assert_eq!(bo.participants[0].address, "b0".repeat(16));

    let messages = adapter.messages(&bo.id).await.unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].direction, Direction::Incoming);
    assert_eq!(messages[0].subject, None);
    assert_eq!(messages[0].author.display_name.as_deref(), Some("Bo"));
    assert_eq!(messages[0].timestamp_ms, Some(1_765_000_000_250));
    assert_eq!(
        adapter.delivery_status(&bo.id, &messages[0].id).await,
        Ok(DeliveryStatus::ReceivedDirect)
    );
    let cy = adapter
        .messages(&LxmfAdapter::conversation_id(&CY))
        .await
        .unwrap();
    assert_eq!(cy[0].subject.as_deref(), Some("Re"));
}

#[tokio::test]
async fn a_message_for_another_destination_is_not_recorded() {
    let mut stray = arrival(3, BO, "", "not for me");
    stray.destination = CY;
    let (adapter, history) = adapter(Scripted::new(Some(true), vec![stray]));
    assert_eq!(adapter.receive_one().await, Ok(None));
    assert!(history.records().unwrap().is_empty());
}

#[tokio::test]
async fn a_key_that_is_not_sixteen_bytes_of_hex_is_not_found() {
    let (adapter, _) = adapter(Scripted::new(Some(true), vec![arrival(4, BO, "", "x")]));
    adapter.receive_one().await.unwrap();
    let upper = ConversationId::new(ProtocolKind::Lxmf, "B0".repeat(16));
    assert_eq!(adapter.messages(&upper).await.unwrap().len(), 1);
    for key in [
        "b0".repeat(15),
        "+b".repeat(16),
        "g0".repeat(16),
        "b0".repeat(17),
    ] {
        let conversation = ConversationId::new(ProtocolKind::Lxmf, key);
        assert_eq!(
            adapter.messages(&conversation).await,
            Err(AdapterError::NotFound)
        );
        let mut draft = Draft::reply_to(conversation);
        draft.body = "x".into();
        assert_eq!(adapter.send(&draft).await, Err(AdapterError::NotFound));
    }
    let misfin = ConversationId::new(ProtocolKind::Misfin, "b0".repeat(16));
    assert_eq!(adapter.messages(&misfin).await, Err(AdapterError::NotFound));
}

#[tokio::test]
async fn an_empty_draft_is_not_sent() {
    let carrier = Scripted::new(Some(true), Vec::new());
    let (adapter, _) = adapter(carrier.clone());
    let result = adapter.send(&draft_to(&BO, Some("title only"), "  ")).await;
    assert!(matches!(result, Err(AdapterError::Unsupported(_))));
    assert!(carrier.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn comms_qualifies_lxmf_conversations_by_this_identitys_destination() {
    let carrier = Scripted::new(Some(true), vec![arrival(5, BO, "", "hello")]);
    let (adapter, _) = adapter(carrier);
    adapter.receive_one().await.unwrap();
    let comms = Comms::new().with_adapter(Box::new(adapter.clone()));
    let inbox = comms.inbox().await;
    assert!(inbox.failures.is_empty());
    let id = inbox.conversations[0].id.clone();
    assert_eq!(id.account_id, Some(AccountId::new("aa".repeat(16))));
    assert_eq!(comms.messages(&id).await.unwrap().len(), 1);
    let mut reply = Draft::reply_to(id.clone());
    reply.body = "back".into();
    let sent = comms.send(&reply).await.unwrap();
    assert_eq!(
        comms.delivery_status(&id, &sent).await,
        Ok(DeliveryStatus::ProtocolAcknowledged)
    );
}
