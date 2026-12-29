use super::{Database, Tx, db_error, signals};
use ant_application::reads::{Delivery, Hint, Inbox, Member, Queries, VerifiedView};
use ant_application::{Error, Hash, Result, SessionKey, Target};
use async_trait::async_trait;
use sqlx::FromRow;
use uuid::Uuid;

const PAGE: usize = 50;

#[derive(FromRow)]
struct Envelope {
    delivery_id: Uuid,
    seq: i64,
    message_id: Uuid,
    thread_id: Uuid,
    from_agent_id: String,
    to_agent_id: Option<String>,
    task_id: Option<String>,
    group_id: String,
    kind: String,
    body: String,
    reply_to: Option<Uuid>,
}

impl From<Envelope> for Delivery {
    fn from(e: Envelope) -> Self {
        // A private branch retains task restrictions but never becomes a
        // task broadcast. Expose only the target, not the frozen member list.
        let target = match (e.to_agent_id, &e.task_id) {
            (Some(id), _) => Target::Agent { id },
            (_, Some(task)) => Target::Task { id: task.clone() },
            _ => Target::Group { id: e.group_id },
        };
        Self {
            delivery_id: e.delivery_id,
            seq: e.seq,
            message_id: e.message_id,
            thread_id: e.thread_id,
            from_agent_id: e.from_agent_id,
            target,
            task_id: e.task_id,
            kind: e.kind,
            body: e.body,
            reply_to: e.reply_to,
        }
    }
}

#[async_trait]
impl Queries for Database {
    async fn verified_view(&self, session: &SessionKey) -> Result<VerifiedView> {
        let (tx, view) = self.authenticated(session).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(view)
    }

    async fn members(&self, session: &SessionKey, group: &str) -> Result<Vec<Member>> {
        let (mut tx, view) = self.authenticated(session).await?;
        let a = view.subject;
        a.check_group(group)?;
        let agents: Vec<String> = sqlx::query_scalar(
            "SELECT agent_id FROM current_bindings WHERE workspace_id=$1 AND group_id=$2
               ORDER BY agent_id",
        )
        .bind(&a.workspace_id)
        .bind(group)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(agents
            .into_iter()
            .map(|agent_id| Member { agent_id })
            .collect())
    }

    async fn inbox(&self, session: &SessionKey, group: &str, after: Option<Uuid>) -> Result<Inbox> {
        let (mut tx, view) = self.authenticated(session).await?;
        let a = view.subject;
        a.check_group(group)?;
        // This prototype has one inbox view per binding. A cursor is never
        // interpreted as a global sequence or an acknowledgment.
        let start: i64 = if let Some(cursor) = after {
            sqlx::query_scalar(
                "SELECT seq FROM readable_deliveries
                  WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3
                    AND membership_epoch=$4 AND delivery_id=$5",
            )
            .bind(&a.workspace_id)
            .bind(group)
            .bind(&a.agent_id)
            .bind(a.membership_epoch)
            .bind(cursor)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::BadCursor)?
        } else {
            0
        };
        let mut rows = sqlx::query_as::<_, Envelope>(
            "SELECT delivery_id,seq,message_id,thread_id,from_agent_id,to_agent_id,
                    task_id,group_id,kind,body,reply_to
               FROM readable_deliveries d JOIN messages m USING (workspace_id,group_id,thread_id,message_id)
              WHERE workspace_id=$1 AND group_id=$2 AND d.agent_id=$3
                AND d.membership_epoch=$4 AND seq>$5 ORDER BY seq LIMIT $6",
        )
        .bind(&a.workspace_id)
        .bind(group)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(start)
        .bind(PAGE as i64 + 1)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        let next_cursor = (rows.len() > PAGE).then(|| rows[PAGE - 1].delivery_id);
        rows.truncate(PAGE);
        Ok(Inbox {
            view_id: a.view_id,
            next_cursor,
            deliveries: rows.into_iter().map(Delivery::from).collect(),
        })
    }

    async fn events(&self, session: &SessionKey, after: Option<Uuid>) -> Result<Vec<Hint>> {
        let (tx, view) = self.authenticated(session).await?;
        Self::event_page(tx, view, after, session.signer().is_some()).await
    }
}

impl Database {
    /// Install the local watch after authenticating the binding, but before
    /// taking the READ COMMITTED snapshot of the replay page. A racing commit
    /// is then either visible in the page or covered by the watch (or both).
    pub async fn subscribe_events<T: Send>(
        &self,
        session: &SessionKey,
        after: Option<Uuid>,
        subscribe: impl FnOnce(Hash) -> T + Send,
    ) -> Result<(T, Vec<Hint>)> {
        let (tx, view) = self.authenticated(session).await?;
        let watch = subscribe(signals::route(view.subject.view_id));
        let page = Self::event_page(tx, view, after, session.signer().is_some()).await?;
        Ok((watch, page))
    }

    async fn event_page(
        mut tx: Tx,
        view: VerifiedView,
        after: Option<Uuid>,
        temporary: bool,
    ) -> Result<Vec<Hint>> {
        let a = view.subject;
        let start: i64 = if let Some(cursor) = after {
            sqlx::query_scalar(
                "SELECT position FROM readable_events
                  WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3
                    AND membership_epoch=$4 AND event_id=$5",
            )
            .bind(&a.workspace_id)
            .bind(&a.group_id)
            .bind(&a.agent_id)
            .bind(a.membership_epoch)
            .bind(cursor)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::BadCursor)?
        } else {
            0
        };
        let hints = sqlx::query_as::<_, (Uuid, String, i32, i64)>(
            "SELECT event_id,kind,schema_version,position FROM readable_events
              WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3
                AND membership_epoch=$4 AND position>$5 ORDER BY position LIMIT $6",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(start)
        .bind(PAGE as i64)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        if temporary {
            crate::signed::still_live(&mut tx, a.view_id).await?;
        }
        tx.commit().await.map_err(db_error)?;
        Ok(hints
            .into_iter()
            .map(|(event_id, kind, schema_version, position)| Hint {
                event_id,
                kind,
                schema_version,
                position,
            })
            .collect())
    }
}
