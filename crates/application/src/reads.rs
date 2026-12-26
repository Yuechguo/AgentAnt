use super::{Error, Result, SessionKey, Target, access::Subject};
use async_trait::async_trait;
use serde::Serialize;
use uuid::Uuid;

/// Internal scope for an external read. Never deserialize it from a caller.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedView {
    pub subject: Subject,
    pub policy_rev: i64,
}

/// Do not hold a DB transaction across an authority or memory call. The
/// operation must still check each object and source via `access::Access`.
/// Discard even a successful result if the session or group policy changed.
pub async fn guarded_read<T>(
    db: &impl Queries,
    session: &SessionKey,
    group: &str,
    read: impl AsyncFnOnce(&VerifiedView) -> Result<T>,
) -> Result<T> {
    let view = db.verified_view(session).await?;
    view.subject.check_group(group)?;
    let result = read(&view).await?;
    if db.verified_view(session).await? != view {
        return Err(Error::NotFound);
    }
    Ok(result)
}

#[derive(Serialize)]
pub struct Binding {
    pub group_id: String,
    pub agent_id: String,
    pub membership_epoch: i64,
}

#[derive(Serialize)]
pub struct Member {
    pub agent_id: String,
}

#[derive(Serialize)]
pub struct Delivery {
    pub delivery_id: Uuid,
    pub seq: i64,
    pub message_id: Uuid,
    pub thread_id: Uuid,
    pub from_agent_id: String,
    pub target: Target,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(rename = "type")]
    pub kind: String,
    pub body: String,
    pub reply_to: Option<Uuid>,
}

#[derive(Serialize)]
pub struct Inbox {
    pub view_id: Uuid,
    pub next_cursor: Option<Uuid>,
    pub deliveries: Vec<Delivery>,
}

/// A hint has no message body, sender, task or resource reference.
#[derive(Serialize)]
pub struct Hint {
    pub event_id: Uuid,
    #[serde(rename = "type")]
    pub kind: String,
    pub schema_version: i32,
    pub position: i64,
}

#[async_trait]
pub trait Queries: Sync {
    async fn verified_view(&self, session: &SessionKey) -> Result<VerifiedView>;
    async fn binding(&self, session: &SessionKey) -> Result<Binding> {
        let actor = self.verified_view(session).await?.subject;
        Ok(Binding {
            group_id: actor.group_id,
            agent_id: actor.agent_id,
            membership_epoch: actor.membership_epoch,
        })
    }
    async fn members(&self, session: &SessionKey, group: &str) -> Result<Vec<Member>>;
    async fn inbox(&self, session: &SessionKey, group: &str, after: Option<Uuid>) -> Result<Inbox>;
    async fn events(&self, session: &SessionKey, after: Option<Uuid>) -> Result<Vec<Hint>>;
}
