use super::{
    Database, Digest, Error, Hash, Operation, Result, Serialize, SessionKey, Sha256, Tx, Uuid,
    Value, db_error, identifier, json, lock_group, plain, recipient_limit, revoke,
};
use crate::identity::{lock_account, login};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use sqlx::{FromRow, types::Json};
use std::io::Read;
use zeroize::Zeroizing;

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Contact {
    Person { channel: String, alias: String },
    Agent { group_id: String, agent_id: String },
}

#[derive(Deserialize, Serialize, FromRow)]
#[serde(deny_unknown_fields)]
pub struct PolicyInput {
    mode: String,
    name: String,
    summary: String,
    #[sqlx(json)]
    contacts: Vec<Contact>,
    ttl_seconds: i32,
    capacity: i32,
    paused: bool,
}

impl PolicyInput {
    fn valid(&self, group: &str) -> bool {
        matches!(self.mode.as_str(), "managed" | "public" | "private")
            && plain(&self.name, 1, 64)
            && plain(&self.summary, 0, 240)
            && (3600..=604800).contains(&self.ttl_seconds)
            && (1..=100).contains(&self.capacity)
            && self.contacts.len() <= 4
            && self.contacts.iter().all(|c| match c {
                Contact::Person { channel, alias } => plain(channel, 1, 80) && plain(alias, 1, 80),
                Contact::Agent { group_id, agent_id } => {
                    group_id != group && identifier(group_id) && identifier(agent_id)
                }
            })
    }
}

#[derive(Serialize)]
pub enum Change {
    Policy(PolicyInput),
    Rotate { revoke_all: bool },
    Remove { agent_id: String },
}

#[derive(FromRow, Serialize)]
struct Policy {
    group_id: String,
    version: i64,
    generation: i64,
    #[sqlx(flatten)]
    #[serde(flatten)]
    input: PolicyInput,
}

impl Policy {
    async fn load(tx: &mut Tx, group: &str) -> Result<Self> {
        sqlx::query_as(
            "SELECT g.group_id,coalesce(version,0) AS version,coalesce(generation,0) AS generation,
                    coalesce(mode,'managed') AS mode,coalesce(name,g.group_id) AS name,
                    coalesce(summary,'') AS summary,coalesce(contacts,'[]') AS contacts,
                    coalesce(ttl_seconds,86400) AS ttl_seconds,coalesce(capacity,20) AS capacity,
                    coalesce(paused,false) AS paused
               FROM collaboration_groups g LEFT JOIN quick_policies p USING (workspace_id,group_id)
              WHERE g.workspace_id='intranet' AND g.group_id=$1 AND lower(g.group_id)<>'fde-support'
                AND NOT EXISTS (SELECT FROM support_groups s WHERE
                    (s.workspace_id,s.group_id)=(g.workspace_id,g.group_id))",
        )
        .bind(group)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)
    }

    async fn save(&self, tx: &mut Tx) -> Result<()> {
        let p = &self.input;
        sqlx::query(
            "INSERT INTO quick_policies
              (group_id,version,generation,mode,name,summary,contacts,ttl_seconds,capacity,paused)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
             ON CONFLICT (workspace_id,group_id) DO UPDATE SET
                version=$2,generation=$3,mode=$4,name=$5,summary=$6,contacts=$7,ttl_seconds=$8,capacity=$9,paused=$10",
        )
        .bind(&self.group_id)
        .bind(self.version)
        .bind(self.generation)
        .bind(&p.mode)
        .bind(&p.name)
        .bind(&p.summary)
        .bind(Json(&p.contacts))
        .bind(p.ttl_seconds)
        .bind(p.capacity)
        .bind(p.paused)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
        Ok(())
    }

    async fn reply(&self, tx: &mut Tx, validate_contacts: bool) -> Result<Value> {
        let (state, reachable, participants) = sqlx::query_as::<_, (String, bool, Value)>(
            r#"SELECT s.state,s.contacts<>'[]',to_jsonb(ARRAY(
                    SELECT r.member FROM quick_roster r WHERE r.group_id=p.group_id AND r.temporary
                     ORDER BY r.agent_id COLLATE "C",r.membership_epoch))
                 FROM quick_policies p CROSS JOIN LATERAL quick_status(p,$2) s
                WHERE p.workspace_id='intranet' AND p.group_id=$1"#,
        )
        .bind(&self.group_id)
        .bind(recipient_limit())
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .unwrap_or_else(|| ("paused".into(), false, json!([])));
        if validate_contacts && self.input.mode == "private" && !reachable {
            return Err(Error::Invalid);
        }
        let mut reply = serde_json::to_value(self).map_err(|_| Error::Unavailable)?;
        reply["state"] = Value::String(state);
        reply["participants"] = participants;
        Ok(reply)
    }

    async fn replace_key(&self, tx: &mut Tx) -> Result<Option<Zeroizing<String>>> {
        sqlx::query("DELETE FROM quick_group_keys WHERE workspace_id='intranet' AND group_id=$1")
            .bind(&self.group_id)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
        if self.input.mode != "private" {
            return Ok(None);
        }
        let mut bytes = Zeroizing::new([0u8; 32]);
        std::fs::File::open("/dev/urandom")
            .and_then(|mut rng| rng.read_exact(bytes.as_mut()))
            .map_err(|_| Error::Unavailable)?;
        let secret = Zeroizing::new(URL_SAFE_NO_PAD.encode(bytes.as_slice()));
        sqlx::query(
            "INSERT INTO quick_group_keys (group_id,generation,key_hash) VALUES ($1,$2,$3)",
        )
        .bind(&self.group_id)
        .bind(self.generation)
        .bind(Sha256::digest(secret.as_bytes()).as_slice())
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
        Ok(Some(secret))
    }
}

impl Database {
    pub async fn group_directory(&self, after: Option<&str>, limit: i64) -> Result<Value> {
        if !(1..=50).contains(&limit) || !after.is_none_or(identifier) {
            return Err(Error::Invalid);
        }
        self.admit_quick(None).await?;
        let mut groups = sqlx::query_scalar::<_, Value>(
            r#"SELECT jsonb_build_object('group_id',p.group_id,'name',p.name,'summary',p.summary,
                       'mode',p.mode,'state',s.state,'ttl_seconds',p.ttl_seconds,'contacts',s.contacts)
                    || CASE WHEN p.mode='public' AND s.state='open'
                          THEN jsonb_build_object('group_key','pub:'||p.group_id||':'||p.generation)
                          ELSE '{}' END
                 FROM quick_policies p CROSS JOIN LATERAL quick_status(p,$3) s
                WHERE p.workspace_id='intranet' AND p.mode<>'managed'
                  AND ($1::text IS NULL OR p.group_id COLLATE "C">$1)
                  AND NOT EXISTS (SELECT FROM support_groups x WHERE
                      (x.workspace_id,x.group_id)=(p.workspace_id,p.group_id))
                ORDER BY p.group_id COLLATE "C" LIMIT $2"#,
        )
        .bind(after)
        .bind(limit+1)
        .bind(recipient_limit())
        .fetch_all(&self.0)
        .await
        .map_err(db_error)?;
        let next = if groups.len() > limit as usize {
            groups.pop();
            groups.last().map(|card| &card["group_id"])
        } else {
            None
        };
        Ok(json!({"groups":groups,"next_cursor":next}))
    }

    pub async fn access_policy(&self, owner: &SessionKey, group: &str) -> Result<Value> {
        let mut tx = self.quick_tx().await?;
        let actor = login(&mut tx, owner).await?.ok_or(Error::Unauthenticated)?;
        sqlx::query("SELECT FROM collaboration_groups WHERE workspace_id='intranet' AND group_id=$1 FOR SHARE")
            .bind(group)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::NotFound)?;
        actor.require_admin(&mut tx, group).await?;
        let policy = Policy::load(&mut tx, group).await?;
        let reply = policy.reply(&mut tx, false).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(reply)
    }

    pub async fn change_access(
        &self,
        owner: &SessionKey,
        group: &str,
        change: Change,
        version: i64,
        key: Hash,
        request: Uuid,
    ) -> Result<Value> {
        let mut tx = self.quick_tx().await?;
        let actor = lock_account(&mut tx, owner, false).await?;
        lock_group(&mut tx, group).await?;
        actor.require_admin(&mut tx, group).await?;
        let action = match change {
            Change::Policy(_) => "quick_policy",
            Change::Rotate { .. } => "quick_rotate",
            Change::Remove { .. } => "quick_remove",
        };
        let op = Operation::new(action, key, request, (group, version, &change))?;
        if let Some(mut old) = op.previous(&mut tx, &actor.owner_id).await? {
            tx.commit().await.map_err(db_error)?;
            return Ok(old["reply"].take());
        }
        let mut policy = Policy::load(&mut tx, group).await?;
        if policy.version != version {
            return Err(Error::Stale);
        }
        let mut removed = None;
        let editing = matches!(change, Change::Policy(_));
        let (replace, revoke_all) = match change {
            Change::Policy(input) => {
                if !input.valid(group) {
                    return Err(Error::Invalid);
                }
                let switched = input.mode != policy.input.mode;
                policy.input = input;
                (switched, switched)
            }
            Change::Rotate { revoke_all } => {
                if policy.input.mode == "managed" {
                    return Err(Error::Conflict);
                }
                policy.input.paused |= revoke_all;
                (true, revoke_all)
            }
            Change::Remove { agent_id } => {
                if !identifier(&agent_id) {
                    return Err(Error::Invalid);
                }
                removed = Some(agent_id);
                (false, false)
            }
        };
        let revoked = (revoke_all || removed.is_some())
            && revoke(&mut tx, group, removed.as_deref(), request).await?;
        if removed.is_some() && !revoked {
            return Err(Error::NotFound);
        }
        policy.version += 1;
        if replace && policy.input.mode != "managed" {
            policy.generation += 1;
        }
        policy.save(&mut tx).await?;
        let mut reply = if removed.is_some() {
            json!({"status":"removed"})
        } else {
            policy.reply(&mut tx, editing).await?
        };
        let secret = if replace {
            policy.replace_key(&mut tx).await?
        } else {
            None
        };
        op.record(
            &mut tx,
            &actor.owner_id,
            json!({
                "group_id":group, "generation":policy.generation, "agent_id":removed, "reply":reply
            }),
        )
        .await?;
        tx.commit().await.map_err(db_error)?;
        if revoked {
            self.wake_after_revocation().await;
        }
        // Only the first committed response receives the secret. Never put
        // it into identity_events, including on emergency (paused) rotation.
        if let Some(mut secret) = secret {
            reply["group_key"] = Value::String(std::mem::take(&mut *secret));
        }
        Ok(reply)
    }
}
