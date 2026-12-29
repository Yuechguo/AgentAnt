//! All steps run inside the application command transaction. The group
//! authorization lock and the operation-key reservation are already held.

use super::{Write, db_error};
use ant_application::{
    Change, Error, MAX_RECIPIENTS, Parent, Receipt, Result, SendMessage, Target,
};
use sqlx::FromRow;
use std::sync::LazyLock;
use uuid::Uuid;

static SEND_LIMIT: LazyLock<usize> = LazyLock::new(|| {
    let configured = std::env::var("AGENTANT_MAIL_MAX_RECIPIENTS").ok();
    let parsed = configured.as_ref().and_then(|s| s.parse().ok());
    let limit = SendMessage::recipient_limit(parsed);
    if configured.is_some() && parsed != Some(limit) {
        eprintln!("Invalid AGENTANT_MAIL_MAX_RECIPIENTS; using the default");
    }
    limit
});

#[derive(FromRow)]
struct Thread {
    thread_id: Uuid,
    scope: String,
    task_id: Option<String>,
    member_count: i32,
}

#[derive(FromRow)]
struct Member {
    agent_id: String,
    membership_epoch: i64,
    mail_grant_id: Option<Uuid>,
    temporary_view: Option<Uuid>,
}

impl Write {
    /// Knowing a thread ID is not proof of access to any particular parent.
    /// In particular a group thread can also contain private replies.
    async fn conversation(&mut self, message: &SendMessage) -> Result<Option<Thread>> {
        let a = &self.actor;
        let mut id = message.thread_id;
        let parent = if let Some(parent) = message.reply_to {
            // Lock only the replier's delivery. A concurrent expiry or
            // revocation must be rechecked on the row after the lock wait.
            let (thread_id, sender, private) = sqlx::query_as::<_, (Uuid, String, bool)>(
                "SELECT thread_id,from_agent_id,to_agent_id IS NOT NULL FROM messages m
                  WHERE workspace_id=$1 AND group_id=$2 AND message_id=$3
                    AND (EXISTS (SELECT FROM permitted_mail_authors p
                         WHERE p.workspace_id=$1 AND p.group_id=$2 AND p.message_id=m.message_id
                           AND p.agent_id=$4 AND p.membership_epoch=$5) OR EXISTS (
                        SELECT FROM deliveries d JOIN permitted_deliveries p USING (delivery_id)
                         WHERE d.workspace_id=$1 AND d.group_id=$2 AND d.message_id=m.message_id
                           AND d.agent_id=$4 AND d.membership_epoch=$5
                           AND d.state NOT IN ('expired','revoked') FOR SHARE OF d))",
            )
            .bind(&a.workspace_id)
            .bind(&a.group_id)
            .bind(parent)
            .bind(&a.agent_id)
            .bind(a.membership_epoch)
            .fetch_optional(&mut *self.tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::NotFound)?;
            if id.is_some_and(|given| given != thread_id) {
                return Err(Error::NotFound);
            }
            id = Some(thread_id);
            Some((sender, private))
        } else {
            None
        };
        let Some(id) = id else { return Ok(None) };
        let thread = sqlx::query_as::<_, Thread>(
            "SELECT thread_id,scope,task_id,member_count FROM threads
              WHERE workspace_id=$1 AND group_id=$2 AND thread_id=$3",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(id)
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        let parent = parent.as_ref().map(|(sender, private)| Parent {
            sender,
            private: *private,
        });
        if !message.can_continue(&thread.scope, thread.task_id.as_deref(), parent) {
            return Err(Error::NotFound);
        }
        Ok(Some(thread))
    }

    /// Resolve a new audience, or intersect an old snapshot with today's
    /// grants. For a private branch only its two parties need to qualify.
    /// No missing participant may silently turn a group write into a subset.
    async fn lock_members(
        &mut self,
        thread: Option<&Thread>,
        task: Option<&str>,
        direct: Option<&str>,
    ) -> Result<Vec<Member>> {
        let a = &self.actor;
        // A thread created by a higher-capacity proxy may exceed today's
        // send limit. Always reauthorize the original audience in full before
        // exposing either a replay or an over-limit error to this actor.
        let limit = if thread.is_some() {
            MAX_RECIPIENTS
        } else {
            *SEND_LIMIT
        };
        let members = sqlx::query_as::<_, Member>(
            r#"WITH task_mail AS MATERIALIZED (
                    SELECT agent_id,membership_epoch,mail_grant_id FROM task_agents
                     WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3
                       AND mail_grant_id IS NOT NULL
                       AND ($4::text IS NULL OR agent_id IN ($4,$5))
                     ORDER BY agent_id COLLATE "C",membership_epoch FOR SHARE
                )
                SELECT b.agent_id,b.membership_epoch,g.mail_grant_id,
                       CASE WHEN p.agent_id IS NOT NULL THEN b.view_id END AS temporary_view
                  FROM current_communication_bindings b
                  LEFT JOIN quick_participants p USING (workspace_id,group_id,agent_id,membership_epoch)
                  LEFT JOIN task_mail g USING (agent_id,membership_epoch)
                 WHERE b.workspace_id=$1 AND b.group_id=$2
                   AND ($3::text IS NULL OR (g.mail_grant_id IS NOT NULL AND EXISTS (
                       SELECT FROM task_mail WHERE agent_id=$5 AND membership_epoch=$7)))
                   AND ($4::text IS NULL OR b.agent_id IN ($4,$5))
                   AND ($6::uuid IS NULL OR EXISTS (
                       SELECT FROM thread_members m
                        WHERE m.workspace_id=$1 AND m.group_id=$2 AND m.thread_id=$6
                          AND m.agent_id=b.agent_id AND m.membership_epoch=b.membership_epoch
                          AND m.mail_grant_id IS NOT DISTINCT FROM g.mail_grant_id))
                 ORDER BY b.agent_id COLLATE "C",b.membership_epoch LIMIT $8 FOR SHARE OF b"#,
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(task)
        .bind(direct)
        .bind(&a.agent_id)
        .bind(thread.map(|t| t.thread_id))
        .bind(a.membership_epoch)
        // Include the sender and one overflow row. Check task access in SQL
        // before this cutoff so an outsider cannot learn the audience size.
        .bind((limit + 2) as i64)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(db_error)?;
        if members.len() > limit + 1 {
            return Err(Error::Invalid);
        }
        self.temporary_views = members.iter().filter_map(|m| m.temporary_view).collect();
        // Only a fresh group broadcast expands the current roster. Replies
        // and idempotent replays retain their original frozen audience.
        if thread.is_none() && direct.is_none() && task.is_none() {
            let mixed = self.temporary_views.iter().any(|v| *v != a.view_id);
            if mixed || self.key.roster_version.is_some() {
                let accepted = self.key.roster_version.as_ref().ok_or(Error::Stale)?;
                let roster: Vec<_> = members
                    .iter()
                    .map(|m| (m.agent_id.clone(), m.membership_epoch))
                    .collect();
                if *accepted != crate::quick::roster_version(&roster) {
                    return Err(Error::Stale);
                }
            }
        }
        let expected = if direct.is_some() {
            Some(2)
        } else {
            thread.map(|t| t.member_count as usize)
        };
        if members.len() < 2
            || expected.is_some_and(|n| members.len() != n)
            || !members
                .iter()
                .any(|m| m.agent_id == a.agent_id && m.membership_epoch == a.membership_epoch)
        {
            return Err(Error::NotFound);
        }
        Ok(members)
    }

    pub(super) async fn authorize_replay(&mut self, message_id: Uuid) -> Result<()> {
        #[derive(FromRow)]
        struct Original {
            #[sqlx(flatten)]
            thread: Thread,
            to_agent_id: Option<String>,
        }
        let a = &self.actor;
        let original = sqlx::query_as::<_, Original>(
            "SELECT thread_id,scope,task_id,member_count,to_agent_id
               FROM messages JOIN threads USING (workspace_id,group_id,thread_id)
              WHERE workspace_id=$1 AND group_id=$2 AND message_id=$3
                AND from_agent_id=$4 AND from_epoch=$5",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(message_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        self.lock_members(
            Some(&original.thread),
            original.thread.task_id.as_deref(),
            original.to_agent_id.as_deref(),
        )
        .await?;
        self.validate_pins(message_id).await
    }

    async fn validate_pins(&mut self, id: Uuid) -> Result<()> {
        let a = &self.actor;
        // This includes the author. A reference cannot be sent by someone
        // who knows its address but is not allowed to expand it themselves.
        let denied:bool=sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM mail_pins p JOIN messages m USING(workspace_id,group_id,message_id)
                 JOIN thread_members t USING(workspace_id,group_id,thread_id)
               WHERE p.workspace_id=$1 AND p.group_id=$2 AND p.message_id=$3
                 AND (m.to_agent_id IS NULL OR t.agent_id IN (m.to_agent_id,m.from_agent_id))
                 AND NOT pins_visible(p,t.agent_id,t.membership_epoch))",
        ).bind(&a.workspace_id).bind(&a.group_id).bind(id)
            .fetch_one(&mut *self.tx).await.map_err(db_error)?;
        if denied {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    async fn pin(&mut self, id: Uuid, message: &SendMessage) -> Result<()> {
        if message.asset_refs.is_empty()
            && message.context_refs.is_empty()
            && message.reply_to.is_none()
        {
            return Ok(());
        }
        let a = &self.actor;
        let count = sqlx::query(
            "WITH deps AS (
              SELECT m.workspace_id,m.group_id,m.message_id,t.task_id,
                 ARRAY(SELECT DISTINCT x FROM jsonb_array_elements(
                    m.asset_refs||coalesce(p.assets,'[]')) AS x) AS assets,
                 ARRAY(SELECT DISTINCT x FROM jsonb_array_elements(
                    m.context_refs||coalesce(p.cards,'[]')) AS x) AS cards
              FROM messages m JOIN threads t USING (workspace_id,group_id,thread_id)
              LEFT JOIN mail_pins p ON (p.workspace_id,p.group_id,p.message_id)=
                   (m.workspace_id,m.group_id,m.reply_to)
              WHERE m.workspace_id=$1 AND m.group_id=$2 AND m.message_id=$3)
             INSERT INTO mail_pins(workspace_id,group_id,message_id,task_id,assets,cards)
              SELECT workspace_id,group_id,message_id,task_id,to_jsonb(assets),to_jsonb(cards)
                FROM deps WHERE cardinality(assets)+cardinality(cards)>0",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(id)
        .execute(&mut *self.tx)
        .await
        .map_err(|e| {
            if e.as_database_error()
                .is_some_and(|e| e.is_check_violation())
            {
                Error::Invalid
            } else {
                db_error(e)
            }
        })?;
        if count.rows_affected() != 0 {
            if !self.temporary_views.is_empty() {
                // A reply can inherit pins that were not present in its body.
                return Err(Error::Forbidden);
            }
            self.validate_pins(id).await?;
        }
        Ok(())
    }

    async fn create_thread(&mut self, message: &SendMessage, members: &[Member]) -> Result<Uuid> {
        let a = &self.actor;
        let id = Uuid::new_v4();
        let count = i32::try_from(members.len()).map_err(|_| Error::Unavailable)?;
        let inserted = sqlx::query(
            "WITH created AS (
                INSERT INTO threads (workspace_id,group_id,thread_id,scope,task_id,member_count)
                VALUES ($1,$2,$3,$4,$5,$6) RETURNING workspace_id,group_id,thread_id
             )
             INSERT INTO thread_members (workspace_id,group_id,thread_id,agent_id,membership_epoch,mail_grant_id)
             SELECT workspace_id,group_id,thread_id,m.* FROM created
             CROSS JOIN unnest($7::text[],$8::bigint[],$9::uuid[]) AS m",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(id)
        .bind(message.target.scope())
        .bind(message.task())
        .bind(count)
        .bind(members.iter().map(|m| m.agent_id.as_str()).collect::<Vec<_>>())
        .bind(members.iter().map(|m| m.membership_epoch).collect::<Vec<_>>())
        .bind(members.iter().map(|m| m.mail_grant_id).collect::<Vec<_>>())
        .execute(&mut *self.tx)
        .await
        .map_err(db_error)?;
        if inserted.rows_affected() != members.len() as u64 {
            return Err(Error::Unavailable);
        }
        Ok(id)
    }

    pub(super) async fn deliver(&mut self, message: &SendMessage) -> Result<Change> {
        if let Target::Group { id } = &message.target {
            self.actor.check_group(id)?;
        }
        let direct = message.target.direct_recipient();
        if direct == Some(self.actor.agent_id.as_str()) {
            return Err(Error::Invalid);
        }
        let thread = self.conversation(message).await?;
        // Even a private answer that omits task_id inherits the original task.
        let task = thread
            .as_ref()
            .map_or_else(|| message.task(), |t| t.task_id.as_deref());
        let members = self.lock_members(thread.as_ref(), task, direct).await?;
        if !self.temporary_views.is_empty()
            && (task.is_some()
                || !message.asset_refs.is_empty()
                || !message.context_refs.is_empty())
        {
            return Err(Error::Forbidden);
        }
        if members.len() > *SEND_LIMIT + 1 {
            return Err(Error::Invalid);
        }
        let thread_id = match thread {
            Some(thread) => thread.thread_id,
            None => self.create_thread(message, &members).await?,
        };
        let a = &self.actor;
        let message_id = Uuid::new_v4();
        let inserted = sqlx::query(
            "INSERT INTO messages (workspace_id,group_id,message_id,thread_id,from_agent_id,
                                   from_epoch,key_hash,kind,body,reply_to,to_agent_id,asset_refs,context_refs)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)
             ON CONFLICT (workspace_id,group_id,from_agent_id,from_epoch,key_hash) DO NOTHING",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(message_id)
        .bind(thread_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(self.key.key_hash.as_slice())
        .bind(message.kind.as_str())
        .bind(&message.body)
        .bind(message.reply_to)
        .bind(direct)
        .bind(sqlx::types::Json(&message.asset_refs))
        .bind(sqlx::types::Json(&message.context_refs))
        .execute(&mut *self.tx)
        .await
        .map_err(db_error)?;
        if inserted.rows_affected() != 1 {
            // The short-lived operation receipt was purged; the natural
            // message key still prevents resending. Roll back the new thread.
            return Err(Error::Expired);
        }
        self.pin(message_id, message).await?;
        let a = &self.actor;

        // Acquire overlapping inbox rows in one bytewise order. Allocate both
        // counters in the same upsert; a claim advances only last_position.
        let deliveries = sqlx::query(
            r#"WITH heads AS (
                  INSERT INTO inbox_heads AS h
                      (workspace_id,group_id,agent_id,membership_epoch,last_seq,last_position)
                  SELECT workspace_id,group_id,agent_id,membership_epoch,1,1 FROM thread_members
                   WHERE workspace_id=$1 AND group_id=$2 AND thread_id=$3 AND agent_id<>$4
                     AND ($5::text IS NULL OR agent_id=$5)
                   ORDER BY agent_id COLLATE "C",membership_epoch
                  ON CONFLICT (workspace_id,group_id,agent_id,membership_epoch)
                  DO UPDATE SET last_seq=h.last_seq+1,last_position=h.last_position+1
                  RETURNING agent_id,membership_epoch,last_seq
               )
               INSERT INTO deliveries (workspace_id,group_id,thread_id,agent_id,membership_epoch,message_id,seq)
               SELECT $1,$2,$3,agent_id,membership_epoch,$6,last_seq FROM heads"#,
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(thread_id)
        .bind(&a.agent_id)
        .bind(direct)
        .bind(message_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_error)?;
        let expected_events = (members.len() - 1) as u64;
        if deliveries.rows_affected() != expected_events {
            return Err(Error::Unavailable);
        }
        Ok(Change {
            receipt: Receipt::Accepted {
                message_id,
                thread_id,
            },
            expected_events,
        })
    }

    /// The heads remain locked until commit. Derive every event from an
    /// actual delivery rather than expanding the group a second time.
    pub(super) async fn mail_events(&mut self, message_id: Uuid) -> Result<u64> {
        let events = sqlx::query(
            "INSERT INTO event_outbox (workspace_id,group_id,agent_id,membership_epoch,
                                      kind,position,request_id,thread_id,protected_message)
             SELECT workspace_id,group_id,agent_id,membership_epoch,'inbox.updated',
                    last_position,$4,thread_id,
                    (SELECT message_id FROM mail_pins WHERE workspace_id=$1 AND group_id=$2 AND message_id=$3)
               FROM deliveries JOIN inbox_heads USING (workspace_id,group_id,agent_id,membership_epoch)
              WHERE workspace_id=$1 AND group_id=$2 AND message_id=$3",
        )
        .bind(&self.actor.workspace_id)
        .bind(&self.actor.group_id)
        .bind(message_id)
        .bind(self.key.request_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_error)?;
        Ok(events.rows_affected())
    }
}
