use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

use crate::comms::{AdapterFailure, Inbox};
use crate::model::{Conversation, ConversationId, Draft, Message, ProtocolKind};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DockSide {
    Left,
    #[default]
    Right,
    Bottom,
}

impl DockSide {
    pub fn is_vertical(self) -> bool {
        matches!(self, DockSide::Left | DockSide::Right)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct DockState {
    pub open: bool,
    pub side: DockSide,
    pub size: f32,
    pub focused: bool,
}

impl Default for DockState {
    fn default() -> Self {
        Self {
            open: false,
            side: DockSide::Right,
            size: 360.0,
            focused: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewMessageForm {
    pub protocol: ProtocolKind,
    pub to: String,
    pub body: String,
}

#[derive(Clone, Debug)]
pub struct ThreadRequest {
    conversation: ConversationId,
    identity: Arc<()>,
}

impl ThreadRequest {
    pub fn conversation(&self) -> &ConversationId {
        &self.conversation
    }
}

impl PartialEq for ThreadRequest {
    fn eq(&self, other: &Self) -> bool {
        self.conversation == other.conversation && Arc::ptr_eq(&self.identity, &other.identity)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CommsPane {
    drafts: HashMap<ConversationId, Draft>,
    pending_thread: Option<ThreadRequest>,
    pub dock: DockState,
    pub inbox: Vec<Conversation>,
    pub failures: Vec<AdapterFailure>,
    pub selected: Option<ConversationId>,
    pub thread: Vec<Message>,
    pub draft: Draft,
    pub send_status: Option<String>,
    pub new_message: Option<NewMessageForm>,
    pub misfin_address: Option<String>,
}

impl CommsPane {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_open(&self) -> bool {
        self.dock.open
    }

    pub fn toggle(&mut self) {
        if self.dock.open {
            self.close();
        } else {
            self.open();
        }
    }

    pub fn open(&mut self) {
        self.dock.open = true;
        self.dock.focused = true;
    }

    pub fn close(&mut self) {
        self.dock.open = false;
        self.dock.focused = false;
    }

    pub fn set_inbox(&mut self, inbox: Inbox) {
        self.inbox = inbox.conversations;
        self.failures = inbox.failures;
        if let Some(selected) = &self.selected
            && !self.inbox.iter().any(|c| &c.id == selected)
        {
            self.clear_selection();
        }
    }

    pub fn select(&mut self, id: ConversationId) {
        if self.selected.as_ref() == Some(&id) {
            return;
        }
        self.park_draft();
        self.draft = self
            .drafts
            .remove(&id)
            .unwrap_or_else(|| Draft::reply_to(id.clone()));
        self.selected = Some(id);
        self.thread.clear();
        self.pending_thread = None;
        self.send_status = None;
    }

    pub fn clear_selection(&mut self) {
        self.park_draft();
        self.selected = None;
        self.thread.clear();
        self.pending_thread = None;
        self.draft = Draft::default();
        self.send_status = None;
    }

    fn park_draft(&mut self) {
        if let Some(id) = self.draft.conversation.clone() {
            self.drafts.insert(id, self.draft.clone());
        }
    }

    pub fn set_send_status(&mut self, status: impl Into<String>) {
        self.send_status = Some(status.into());
    }

    pub fn open_new_message(&mut self) {
        self.clear_selection();
        self.new_message = Some(NewMessageForm::default());
    }

    pub fn close_new_message(&mut self) {
        self.new_message = None;
    }

    pub fn new_message_open(&self) -> bool {
        self.new_message.is_some()
    }

    pub fn set_new_protocol(&mut self, protocol: ProtocolKind) {
        if let Some(form) = self.new_message.as_mut() {
            form.protocol = protocol;
        }
    }

    pub fn set_identity(&mut self, misfin_address: String) {
        self.misfin_address = Some(misfin_address);
    }

    pub fn clear_identity(&mut self) {
        self.misfin_address = None;
        self.send_status = None;
        self.clear_selection();
        self.drafts.clear();
        self.close_new_message();
    }

    pub fn selected(&self) -> Option<&ConversationId> {
        self.selected.as_ref()
    }

    pub fn begin_thread_load(&mut self) -> Option<ThreadRequest> {
        let request = ThreadRequest {
            conversation: self.selected.clone()?,
            identity: Arc::new(()),
        };
        self.pending_thread = Some(request.clone());
        Some(request)
    }

    pub fn set_thread(&mut self, request: &ThreadRequest, messages: Vec<Message>) -> bool {
        if self.pending_thread.as_ref() != Some(request)
            || self.selected.as_ref() != Some(request.conversation())
        {
            return false;
        }
        self.thread = messages;
        self.pending_thread = None;
        true
    }

    pub fn misfin_conversation(&self, correspondent: &str) -> Option<ConversationId> {
        self.inbox
            .iter()
            .find(|c| {
                c.id.protocol == ProtocolKind::Misfin
                    && c.id.key.eq_ignore_ascii_case(correspondent)
            })
            .map(|c| c.id.clone())
    }

    pub fn selected_conversation(&self) -> Option<&Conversation> {
        let id = self.selected.as_ref()?;
        self.inbox.iter().find(|c| &c.id == id)
    }

    pub fn set_draft_body(&mut self, body: impl Into<String>) {
        self.draft.body = body.into();
    }

    pub fn clear_draft(&mut self) {
        self.draft.body.clear();
        self.draft.subject = None;
    }

    pub fn acknowledge_sent(&mut self, submitted: &Draft) -> bool {
        let Some(id) = submitted.conversation.as_ref() else {
            return false;
        };
        if self.draft.conversation.as_ref() == Some(id) {
            if self.draft != *submitted {
                return false;
            }
            self.clear_draft();
            return true;
        }
        if self.drafts.get(id) == Some(submitted) {
            self.drafts.remove(id);
            return true;
        }
        false
    }

    pub fn can_send(&self) -> bool {
        self.draft.conversation.is_some() && !self.draft.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::comms::AdapterFailure;
    use crate::model::{Direction, Identity, MessageBody, MessageId, ProtocolKind};

    fn conversation(key: &str, last: u64) -> Conversation {
        Conversation {
            id: ConversationId::new(ProtocolKind::CommonsChat, key),
            title: key.to_string(),
            participants: Vec::new(),
            last_activity_ms: Some(last),
            unread: 0,
        }
    }

    fn message(id: &str, body: &str) -> Message {
        Message {
            id: MessageId(id.to_string()),
            author: Identity::new(ProtocolKind::CommonsChat, "peer"),
            body: MessageBody::PlainText(body.to_string()),
            subject: None,
            timestamp_ms: Some(1),
            direction: Direction::Incoming,
        }
    }

    #[test]
    fn toggle_opens_and_closes_with_focus() {
        let mut pane = CommsPane::new();
        assert!(!pane.is_open());
        pane.toggle();
        assert!(pane.is_open());
        assert!(pane.dock.focused);
        pane.toggle();
        assert!(!pane.is_open());
        assert!(!pane.dock.focused);
    }

    #[test]
    fn select_aims_the_draft_and_clears_the_prior_thread() {
        let mut pane = CommsPane::new();
        assert!(pane.begin_thread_load().is_none());
        assert!(pane.thread.is_empty());

        let id = ConversationId::new(ProtocolKind::CommonsChat, "abc");
        pane.select(id.clone());
        assert_eq!(pane.selected(), Some(&id));
        assert_eq!(pane.draft.conversation, Some(id));
        assert!(pane.thread.is_empty());

        let request = pane.begin_thread_load().unwrap();
        assert!(pane.set_thread(&request, vec![message("m1", "hi")]));
        assert_eq!(pane.thread.len(), 1);
    }

    #[test]
    fn set_inbox_drops_a_selection_that_vanished() {
        let mut pane = CommsPane::new();
        pane.select(ConversationId::new(ProtocolKind::CommonsChat, "gone"));
        pane.set_inbox(Inbox {
            conversations: vec![conversation("still-here", 10)],
            failures: Vec::new(),
        });
        assert!(
            pane.selected().is_none(),
            "the vanished selection is cleared"
        );
        assert!(pane.thread.is_empty());
    }

    #[test]
    fn set_inbox_keeps_a_selection_that_remains() {
        let mut pane = CommsPane::new();
        let id = ConversationId::new(ProtocolKind::CommonsChat, "keep");
        pane.select(id.clone());
        pane.set_inbox(Inbox {
            conversations: vec![conversation("keep", 10), conversation("other", 5)],
            failures: Vec::new(),
        });
        assert_eq!(pane.selected(), Some(&id));
        assert_eq!(
            pane.selected_conversation().map(|c| c.title.as_str()),
            Some("keep")
        );
    }

    #[test]
    fn inbox_failures_are_surfaced() {
        let mut pane = CommsPane::new();
        pane.set_inbox(Inbox {
            conversations: Vec::new(),
            failures: vec![AdapterFailure {
                account_id: crate::AccountId::new("test-account"),
                protocol: ProtocolKind::Misfin,
                error: crate::AdapterError::Backend("down".to_string()),
            }],
        });
        assert_eq!(pane.failures.len(), 1);
        assert_eq!(pane.failures[0].protocol, ProtocolKind::Misfin);
    }

    #[test]
    fn misfin_conversation_matches_the_correspondent_in_the_loaded_list() {
        let mut pane = CommsPane::new();
        let ana = ConversationId::for_account(ProtocolKind::Misfin, "primary", "ana@example.test");
        let mut misfin_row = conversation("ana@example.test", 10);
        misfin_row.id = ana.clone();
        pane.set_inbox(Inbox {
            conversations: vec![conversation("ana@example.test", 20), misfin_row],
            failures: Vec::new(),
        });
        assert_eq!(pane.misfin_conversation("Ana@Example.test"), Some(ana));
        assert_eq!(pane.misfin_conversation("bob@example.test"), None);
    }

    #[test]
    fn draft_send_readiness_and_clear() {
        let mut pane = CommsPane::new();
        assert!(!pane.can_send(), "no target, no body");
        pane.select(ConversationId::new(ProtocolKind::CommonsChat, "abc"));
        assert!(!pane.can_send(), "target but empty body");
        pane.set_draft_body("hello");
        assert!(pane.can_send());
        pane.clear_draft();
        assert!(!pane.can_send(), "body cleared after send");
        assert_eq!(
            pane.draft.conversation,
            Some(ConversationId::new(ProtocolKind::CommonsChat, "abc"))
        );
    }

    #[test]
    fn attention_changes_preserve_each_draft_and_identity_clear_forgets_them() {
        let mut pane = CommsPane::new();
        let a = conversation("a", 1).id;
        let b = conversation("b", 2).id;
        pane.select(a.clone());
        pane.set_draft_body("Alice's draft");
        pane.draft.subject = Some("subject".into());
        pane.select(a.clone());
        assert_eq!(pane.draft.body, "Alice's draft");
        pane.select(b.clone());
        pane.set_draft_body("Bob's draft");
        pane.clear_selection();
        pane.select(a.clone());
        assert_eq!(pane.draft.body, "Alice's draft");
        assert_eq!(pane.draft.subject.as_deref(), Some("subject"));
        pane.set_inbox(Inbox {
            conversations: vec![],
            failures: vec![],
        });
        pane.select(b);
        assert_eq!(pane.draft.body, "Bob's draft");
        pane.clear_identity();
        pane.select(a);
        assert!(pane.draft.is_empty());
    }

    #[test]
    fn account_qualified_conversations_keep_same_native_key_drafts_separate() {
        let mut pane = CommsPane::new();
        let first =
            ConversationId::for_account(ProtocolKind::CommonsChat, "account-a", "shared-key");
        let second =
            ConversationId::for_account(ProtocolKind::CommonsChat, "account-b", "shared-key");
        pane.select(first.clone());
        pane.set_draft_body("first account draft");
        pane.select(second.clone());
        pane.set_draft_body("second account draft");

        pane.select(first);
        assert_eq!(pane.draft.body, "first account draft");
        pane.select(second);
        assert_eq!(pane.draft.body, "second account draft");
    }

    #[test]
    fn delayed_thread_loads_cannot_attach_after_switch_reload_or_to_another_pane() {
        let a = conversation("a", 1).id;
        let mut pane = CommsPane::new();
        pane.select(a.clone());
        let old = pane.begin_thread_load().unwrap();
        pane.select(conversation("b", 2).id);
        pane.select(a.clone());
        assert!(!pane.set_thread(&old, vec![message("x", "stale")]));
        let first = pane.begin_thread_load().unwrap();
        let last = pane.begin_thread_load().unwrap();
        assert!(!pane.set_thread(&first, vec![message("x", "stale")]));
        let mut other = CommsPane::new();
        other.select(a);
        other.begin_thread_load();
        assert!(!other.set_thread(&last, vec![message("x", "wrong pane")]));
        assert!(pane.set_thread(&last, vec![message("y", "fresh")]));
        assert!(!pane.set_thread(&last, vec![]));
    }

    #[test]
    fn delayed_send_acknowledgment_preserves_other_and_newer_edits() {
        let mut pane = CommsPane::new();
        let a = conversation("a", 1).id;
        let b = conversation("b", 2).id;
        pane.select(a.clone());
        pane.set_draft_body("submitted");
        let sent = pane.draft.clone();
        pane.select(b);
        pane.set_draft_body("other");
        assert!(pane.acknowledge_sent(&sent));
        assert_eq!(pane.draft.body, "other");
        pane.select(a);
        assert!(pane.draft.is_empty());
        pane.set_draft_body("newer edit");
        assert!(!pane.acknowledge_sent(&sent));
        assert_eq!(pane.draft.body, "newer edit");
    }
}
