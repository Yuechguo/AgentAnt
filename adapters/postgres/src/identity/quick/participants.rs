use super::{
    Database, Digest, Error, Hash, Operation, Result, SessionKey, Sha256, Tx, Uuid, Value,
    db_error, enabled, json, lock_group, plain, recipient_limit, revoke,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Deserializer};
use sqlx::FromRow;
use zeroize::Zeroizing;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Join {
    pub public_key: String,
    pub name: String,
    pub description: String,
    #[serde(default, deserialize_with = "group_key")]
    pub group_key: String,
}

// Missing, malformed and incorrect admission values all fail the same check.
fn group_key<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(key) => key,
        _ => String::new(),
    })
}

#[derive(FromRow)]
struct Guest {
    owner_id: String,
    group_id: String,
    agent_id: String,
    generation: i64,
    // Keep the fingerprint reserved even after the profile stops being live.
    profile: Option<Value>,
}

impl Guest {
    async fn lookup(tx: &mut Tx, fingerprint: &Hash) -> Result<Option<Self>> {
        sqlx::query_as(
            "SELECT b.owner_id,q.group_id,q.agent_id,q.generation,
                    r.member || jsonb_build_object('group_id',q.group_id,
                        'joined_at',floor(extract(epoch FROM q.joined_at))::bigint) AS profile
               FROM quick_participants q JOIN group_agents b USING (workspace_id,group_id,agent_id,membership_epoch)
               LEFT JOIN quick_roster r USING (workspace_id,group_id,agent_id,membership_epoch)
              WHERE q.workspace_id='intranet' AND q.fingerprint=$1",
        )
        .bind(fingerprint.as_slice())
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)
    }

    fn metadata(&self, status: &str) -> Value {
        json!({"group_id":self.group_id,"agent_id":self.agent_id,"generation":self.generation,"status":status})
    }
}

impl Database {
    pub async fn quick_join(
        &self,
        group: &str,
        fingerprint: Hash,
        input: Join,
        key: Hash,
        request: Uuid,
    ) -> Result<Value> {
        self.admit_quick(Some(group)).await?;
        // Profiles go into the roster and owner replies. Reject a misplaced
        // admission value before any profile text reaches PostgreSQL.
        let group_key = Zeroizing::new(input.group_key);
        if !group_key.is_empty()
            && (input.name.contains(group_key.as_str())
                || input.description.contains(group_key.as_str()))
        {
            return Err(Error::Forbidden);
        }
        let proof = Sha256::digest(group_key.as_bytes());
        drop(group_key);
        let public = STANDARD
            .decode(&input.public_key)
            .map_err(|_| Error::Unauthenticated)?;
        if public.len() != 32 || Sha256::digest(&public).as_slice() != fingerprint {
            return Err(Error::Unauthenticated);
        }
        let name = input.name.trim();
        let description = input.description.trim();
        if !plain(name, 1, 48)
            || !plain(description, 1, 200)
            || input
                .name
                .chars()
                .chain(input.description.chars())
                .any(char::is_control)
        {
            return Err(Error::Invalid);
        }
        let op = Operation::new(
            "quick_join",
            key,
            request,
            (
                group,
                fingerprint,
                &input.name,
                &input.description,
                proof.as_slice(),
            ),
        )?;
        let mut tx = self.0.begin().await.map_err(db_error)?;
        lock_group(&mut tx, group).await?;
        // A retry after rotation or filling the last seat can still recover
        // the original live identity. A new intent cannot reuse this signer.
        if let Some(guest) = Guest::lookup(&mut tx, &fingerprint).await? {
            if guest.group_id != group {
                return Err(Error::NotFound);
            }
            let profile = guest.profile.ok_or(Error::Unauthenticated)?;
            op.previous(&mut tx, &guest.owner_id)
                .await?
                .ok_or(Error::IdentityConflict)?;
            tx.commit().await.map_err(db_error)?;
            return Ok(profile);
        }
        let status: String =
            sqlx::query_scalar("SELECT enroll_quick_participant($1,$2,$3,$4,$5,$6)")
                .bind(group)
                .bind(proof.as_slice())
                .bind(public)
                .bind(name)
                .bind(description)
                .bind(recipient_limit())
                .fetch_one(&mut *tx)
                .await
                .map_err(|e| {
                    // Different group locks can race for the same signing key.
                    if e.as_database_error()
                        .is_some_and(|e| e.is_unique_violation())
                    {
                        Error::IdentityConflict
                    } else {
                        db_error(e)
                    }
                })?;
        match status.as_str() {
            "joined" => (),
            "unlisted" => return Err(Error::NotFound),
            "forbidden" => return Err(Error::Forbidden),
            "closed" => return Err(Error::Conflict),
            _ => return Err(Error::Unavailable),
        }
        let guest = Guest::lookup(&mut tx, &fingerprint)
            .await?
            .ok_or(Error::Unavailable)?;
        op.record(&mut tx, &guest.owner_id, guest.metadata("joined"))
            .await?;
        let profile = guest.profile.ok_or(Error::Unavailable)?;
        tx.commit().await.map_err(db_error)?;
        Ok(profile)
    }

    pub async fn quick_participant(&self, fingerprint: Hash) -> Result<Value> {
        let (mut tx, _) = self
            .authenticated(&SessionKey::from_verified_signer(fingerprint))
            .await?;
        enabled(&mut tx).await?;
        let profile = Guest::lookup(&mut tx, &fingerprint)
            .await?
            .and_then(|guest| guest.profile)
            .ok_or(Error::Unauthenticated)?;
        tx.commit().await.map_err(db_error)?;
        Ok(profile)
    }

    pub async fn quick_leave(&self, fingerprint: Hash, key: Hash, request: Uuid) -> Result<Value> {
        let mut tx = self.quick_tx().await?;
        let group: String =
            sqlx::query_scalar("SELECT group_id FROM quick_participants WHERE fingerprint=$1")
                .bind(fingerprint.as_slice())
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?
                .ok_or(Error::Unauthenticated)?;
        lock_group(&mut tx, &group).await?;
        let guest = Guest::lookup(&mut tx, &fingerprint)
            .await?
            .ok_or(Error::Unauthenticated)?;
        let op = Operation::new("quick_leave", key, request, fingerprint)?;
        let replay = op.previous(&mut tx, &guest.owner_id).await?.is_some();
        if !replay {
            if guest.profile.is_none()
                || !revoke(&mut tx, &group, Some(&guest.agent_id), request).await?
            {
                return Err(Error::Unauthenticated);
            }
            op.record(&mut tx, &guest.owner_id, guest.metadata("left"))
                .await?;
        }
        tx.commit().await.map_err(db_error)?;
        if !replay {
            self.wake_after_revocation().await;
        }
        Ok(json!({"status":"left"}))
    }
}
