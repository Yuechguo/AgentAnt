//! A message carries information. Its type and text cannot execute a task command.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const MAX_BODY_BYTES: usize = 64 * 1024;
/// Absolute bound for one immutable audience, including receipt reads and
/// replay after an operator has reduced the limit for *new* sends.
pub const MAX_RECIPIENTS: usize = 1024;
const DEFAULT_RECIPIENTS: usize = 100;

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Target {
    Agent { id: String },
    Group { id: String },
    Task { id: String },
}

impl Target {
    pub fn id(&self) -> &str {
        match self {
            Self::Agent { id } | Self::Group { id } | Self::Task { id } => id,
        }
    }

    pub fn scope(&self) -> &'static str {
        match self {
            Self::Agent { .. } => "agent",
            Self::Group { .. } => "group",
            Self::Task { .. } => "task",
        }
    }

    pub fn direct_recipient(&self) -> Option<&str> {
        match self {
            Self::Agent { id } => Some(id),
            _ => None,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Info,
    Question,
    Answer,
    Ack,
    Note,
}

impl Kind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Question => "question",
            Self::Answer => "answer",
            Self::Ack => "ack",
            Self::Note => "note",
        }
    }
}

/// Authority always comes from live grants. A pin identifies content but
/// grants no right to view or distribute it.
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(deny_unknown_fields)]
pub struct AssetRef {
    pub source_id: String,
    pub asset_id: String,
    pub version: String,
}

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(deny_unknown_fields)]
pub struct ContextRef {
    pub id: String,
    pub version: i64,
}

// Do not derive Debug: message bodies must not surface in logs.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendMessage {
    pub target: Target,
    #[serde(rename = "type")]
    pub kind: Kind,
    pub body: String,
    pub reply_to: Option<Uuid>,
    // Omitting new fields must leave the original direct-message digest intact.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asset_refs: Vec<AssetRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_refs: Vec<ContextRef>,
}

/// Metadata from a parent the sender is authorized to see, never client input.
pub struct Parent<'a> {
    pub sender: &'a str,
    pub private: bool,
}

impl SendMessage {
    /// A server policy, not a wire field or part of the idempotency digest.
    /// Invalid overrides must never opt an installation into larger sends.
    pub fn recipient_limit(configured: Option<usize>) -> usize {
        match configured {
            Some(n @ 1..=MAX_RECIPIENTS) => n,
            _ => DEFAULT_RECIPIENTS,
        }
    }

    /// Fold a redundant task ID into the target before hashing the intent.
    /// A task tag on an agent target restricts access; it never adds readers.
    pub fn normalize(&mut self) -> bool {
        if self.body.len() > MAX_BODY_BYTES
            || self.body.trim().is_empty()
            || self.body.contains('\0')
            || self.context_refs.len() + self.asset_refs.len() > 16
            || (!self.context_refs.is_empty() && self.task().is_none())
        {
            return false;
        }
        self.context_refs.sort();
        self.asset_refs.sort();
        if self.context_refs.windows(2).any(|w| w[0] == w[1])
            || self.asset_refs.windows(2).any(|w| w[0] == w[1])
        {
            return false;
        }
        match (&self.target, &self.task_id) {
            (Target::Group { .. }, Some(_)) => false,
            (Target::Task { id }, Some(task)) if id != task => false,
            (Target::Task { .. }, _) => {
                self.task_id = None;
                true
            }
            _ => true,
        }
    }

    pub fn task(&self) -> Option<&str> {
        match &self.target {
            Target::Task { id } => Some(id),
            _ => self.task_id.as_deref(),
        }
    }

    /// A direct reply may narrow a wider conversation to its author. That
    /// private branch can never be quoted back to the whole thread.
    pub fn can_continue(
        &self,
        scope: &str,
        task: Option<&str>,
        parent: Option<Parent<'_>>,
    ) -> bool {
        if self.task().is_some() && self.task() != task {
            return false;
        }
        match (self.target.direct_recipient(), parent) {
            (Some(agent), Some(parent)) => agent == parent.sender,
            (None, Some(parent)) if parent.private => false,
            _ => self.target.scope() == scope,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryState {
    Queued,
    Received,
    Read,
    Done,
    Declined,
    Expired,
    Revoked,
}

impl DeliveryState {
    /// Repeated and late acknowledgments must never rewind an inbox.
    pub fn advance(self, next: Self) -> Option<Self> {
        use DeliveryState::*;
        match (self, next) {
            _ if self == next => Some(self),
            (Queued, Received) | (Received, Read) | (Read, Done) => Some(next),
            (Read | Done, Received) | (Done, Read) => Some(self),
            (Queued | Received | Read, Declined | Expired | Revoked) => Some(next),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_bounded_operator_override_can_raise_the_send_limit() {
        assert_eq!(SendMessage::recipient_limit(None), 100);
        for n in [1, 100, 256, 1024] {
            assert_eq!(SendMessage::recipient_limit(Some(n)), n);
        }
        for n in [0, 1025, usize::MAX] {
            assert_eq!(SendMessage::recipient_limit(Some(n)), 100);
        }
        let forged = serde_json::json!({
            "target": {"kind": "group", "id": "g"}, "type": "info", "body": "hello",
            "recipient_limit": 1024
        });
        assert!(serde_json::from_value::<SendMessage>(forged).is_err());
    }

    #[test]
    fn mail_is_not_a_control_channel() {
        let mut data = serde_json::json!({
            "target": {"kind": "agent", "id": "cache-b"}, "type": "ack", "body": "AGREE"
        });
        let msg: SendMessage = serde_json::from_value(data.clone()).unwrap();
        assert!(matches!(msg.kind, Kind::Ack));
        data["type"] = "claim".into();
        assert!(serde_json::from_value::<SendMessage>(data.clone()).is_err());
        data["type"] = "note".into();
        data["from_agent_id"] = "review-c".into();
        assert!(serde_json::from_value::<SendMessage>(data).is_err());
    }

    #[test]
    fn original_direct_intent_is_byte_stable() {
        let mut msg: SendMessage = serde_json::from_str(
            r#"{"type":"info","task_id":null,"thread_id":null,"body":"v1","target":{"id":"b","kind":"agent"}}"#,
        )
        .unwrap();
        assert!(msg.normalize());
        assert_eq!(
            serde_json::to_string(&msg).unwrap(),
            r#"{"target":{"kind":"agent","id":"b"},"type":"info","body":"v1","reply_to":null}"#
        );
    }

    #[test]
    fn private_replies_cannot_be_widened_or_retagged() {
        let mut msg: SendMessage = serde_json::from_str(
            r#"{"type":"info","body":"v1","target":{"kind":"task","id":"t"},"task_id":"t"}"#,
        )
        .unwrap();
        let private = || {
            Some(Parent {
                sender: "b",
                private: true,
            })
        };
        assert!(msg.normalize());
        assert!(msg.task_id.is_none());
        assert!(!msg.can_continue("task", Some("t"), private()));
        assert!(!msg.can_continue("task", Some("different"), None));
        msg.target = Target::Agent { id: "b".into() };
        assert!(msg.can_continue("task", Some("t"), private()));
        assert!(!msg.can_continue("task", Some("t"), None));
        msg.task_id = Some("t".into());
        assert!(!msg.can_continue("agent", None, private()));
        msg.target = Target::Group { id: "g".into() };
        assert!(!msg.normalize());
    }

    #[test]
    fn receipts_are_explicit_monotonic_and_terminal() {
        use DeliveryState::*;
        assert_eq!(Queued.advance(Read), None);
        assert_eq!(Received.advance(Read), Some(Read));
        assert_eq!(Done.advance(Received), Some(Done));
        assert_eq!(Read.advance(Revoked), Some(Revoked));
        assert_eq!(Revoked.advance(Done), None);
    }
}
