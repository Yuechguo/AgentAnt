use super::{Letter, letters, page_size, target};
use crate::{db_error, flow::Flow};
use ant_application::{Error, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadList {
    after: Option<Uuid>,
    limit: Option<u8>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Order {
    Asc,
    Desc,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadPage {
    after: Option<Uuid>,
    limit: Option<u8>,
    order: Option<Order>,
}

// Both reads include the anchor in the authorized result. A guessed ID, a
// withdrawn message or a thread whose latest message changed cannot page it.
fn trim_page<T>(
    rows: &mut Vec<T>,
    after: Option<Uuid>,
    size: usize,
    id: impl Fn(&T) -> Uuid,
) -> Result<Option<Uuid>> {
    if let Some(after) = after {
        if rows.first().map(&id) != Some(after) {
            return Err(Error::BadCursor);
        }
        rows.remove(0);
    }
    let next = (rows.len() > size).then(|| id(&rows[size - 1]));
    rows.truncate(size);
    Ok(next)
}

#[derive(FromRow)]
struct Summary {
    thread_id: Uuid,
    scope: String,
    task_id: Option<String>,
    message_count: i64,
    message_id: Uuid,
    from_agent_id: String,
    to_agent_id: Option<String>,
    created_at: i64,
    preview: String,
}

pub async fn threads(mut f: Flow, page: ThreadList) -> Result<Value> {
    let size = page_size(page.limit)?;
    let a = &f.actor;
    // Do not aggregate thread_members: private replies must not affect a
    // third party's preview, ordering, count or cursor. Authors never receive
    // their own delivery. Keep bodies out of the sort and fetch just one
    // excerpt per result, independent of the device's inbox offset.
    let mut rows = sqlx::query_as::<_, Summary>(
        "WITH visible AS (
             SELECT message_id FROM permitted_deliveries
              WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
                AND state NOT IN ('expired','revoked')
             UNION ALL
             SELECT message_id FROM permitted_mail_authors
              WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
         ), latest AS MATERIALIZED (
             SELECT DISTINCT ON (m.thread_id) m.thread_id,m.message_id,m.created_at,
                    count(*) OVER (PARTITION BY m.thread_id) AS message_count
               FROM visible JOIN messages m USING (message_id)
              WHERE m.workspace_id=$1 AND m.group_id=$2
              ORDER BY m.thread_id,m.created_at DESC,m.message_id DESC
         ), page AS (
             SELECT * FROM latest
              WHERE $5::uuid IS NULL OR (created_at,message_id) <= (
                    SELECT created_at,message_id FROM latest WHERE message_id=$5)
              ORDER BY created_at DESC,message_id DESC LIMIT $6
         )
         SELECT p.thread_id,t.scope,t.task_id,p.message_count,p.message_id,
                m.from_agent_id,m.to_agent_id,floor(extract(epoch FROM p.created_at))::bigint AS created_at,
                left(m.body,160) AS preview
           FROM page p JOIN messages m ON (m.workspace_id,m.group_id,m.message_id)=($1,$2,p.message_id)
           JOIN threads t ON (t.workspace_id,t.group_id,t.thread_id)=($1,$2,p.thread_id)
          ORDER BY p.created_at DESC,p.message_id DESC",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(page.after)
    .bind(size as i64 + 2)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    let next = trim_page(&mut rows, page.after, size, |m| m.message_id)?;
    let threads: Vec<_> = rows
        .into_iter()
        .map(|m| {
            json!({
                "thread_id":m.thread_id, "scope":m.scope, "task_id":m.task_id,
                "message_count":m.message_count,
                "latest":{
                    "message_id":m.message_id, "created_at":m.created_at,
                    "from_agent_id":m.from_agent_id, "preview":m.preview,
                    "target":target(&a.group_id, m.to_agent_id.as_deref(), m.task_id.as_deref())
                }
            })
        })
        .collect();
    let result = json!({
        "group_id":a.group_id, "agent_id":a.agent_id, "membership_epoch":a.membership_epoch,
        "threads":threads, "next_cursor":next
    });
    f.finish(result).await
}

pub async fn thread_messages(mut f: Flow, id: Uuid, page: ThreadPage) -> Result<Value> {
    let size = page_size(page.limit)?;
    let a = &f.actor;
    // Existing clients start at the beginning. History opens the newest
    // page without fetching every preceding body to reach the last reply.
    let (comparison, order) = match page.order.unwrap_or(Order::Asc) {
        Order::Asc => (">=", "ASC"),
        Order::Desc => ("<=", "DESC"),
    };
    let mut query = sqlx::QueryBuilder::new(
        "SELECT d.delivery_id,d.seq,d.state,m.message_id,m.thread_id,m.from_agent_id,
                floor(extract(epoch FROM m.created_at))::bigint AS created_at,
                m.to_agent_id,t.task_id,m.kind,m.body,m.reply_to,m.asset_refs,m.context_refs
           FROM messages m JOIN threads t USING (workspace_id,group_id,thread_id)
           LEFT JOIN permitted_deliveries d
             ON (d.workspace_id,d.group_id,d.message_id,d.agent_id,d.membership_epoch)
              = (m.workspace_id,m.group_id,m.message_id,$3,$4)
            AND d.state NOT IN ('expired','revoked')
          WHERE m.workspace_id=$1 AND m.group_id=$2 AND m.thread_id=$5
            AND (d.delivery_id IS NOT NULL OR
                 (m.from_agent_id=$3 AND m.from_epoch=$4 AND EXISTS (
                    SELECT FROM permitted_mail_authors p
                     WHERE p.workspace_id=$1 AND p.group_id=$2 AND p.agent_id=$3
                       AND p.membership_epoch=$4 AND p.message_id=m.message_id)))
            AND ($6::uuid IS NULL OR (m.created_at,m.message_id) ",
    );
    query.push(comparison).push(
        " (
                 SELECT created_at,message_id FROM messages
                  WHERE workspace_id=$1 AND group_id=$2 AND thread_id=$5 AND message_id=$6))
          ORDER BY m.created_at ",
    );
    let mut rows = query
        .push(order)
        .push(",m.message_id ")
        .push(order)
        .push(" LIMIT $7")
        .build_query_as::<Letter>()
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(id)
        .bind(page.after)
        .bind(size as i64 + 2)
        .fetch_all(&mut *f.tx)
        .await
        .map_err(db_error)?;
    if page.after.is_none() && rows.is_empty() {
        return Err(Error::NotFound);
    }
    let next = trim_page(&mut rows, page.after, size, |m| m.message_id)?;
    let messages = letters(&mut f, rows).await?;
    f.finish(json!({"thread_id":id,"messages":messages,"next_cursor":next}))
        .await
}
