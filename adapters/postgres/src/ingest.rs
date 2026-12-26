//! The site listener uses a different database role and credential namespace.
//! Only the scheduler ledger advances a batch, never a collector's local cursor.
mod index;
mod manifest;

use crate::{
    Database, Tx, db_error,
    jobs::{self, Lease, Phase},
};
use ant_application::{Error, Hash, Result, SessionKey};
pub use manifest::{BatchInput, Change, Manifest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(FromRow)]
struct Identity {
    site_id: Uuid,
    group_id: String,
    source_id: String,
    mode: String,
    binding_id: Option<Uuid>,
}

pub struct Site {
    tx: Tx,
    who: Identity,
    key: Option<Hash>,
}

impl Database {
    pub async fn ingest_ready(&self) -> Result<()> {
        sqlx::query("SELECT p.run_id,s.site_id FROM active_uploads p,site_keys s LIMIT 0")
            .execute(&self.0)
            .await
            .map_err(db_error)?;
        Ok(())
    }

    pub async fn site(&self, token: &SessionKey, key: Option<Hash>, propose: bool) -> Result<Site> {
        let mut tx = self.0.begin().await.map_err(db_error)?;
        let who: Identity = sqlx::query_as(
            "SELECT site_id,c.group_id,c.source_id,c.mode,b.binding_id
             FROM site_keys s JOIN source_catalog c USING (workspace_id,group_id,source_id)
             LEFT JOIN source_bindings b ON (c.workspace_id,c.group_id,c.source_id)=
                (b.workspace_id,b.group_id,b.source_id) AND b.withdrawn_at IS NULL
             WHERE s.token_hash=$1 AND s.expires_at>clock_timestamp() AND s.revoked_at IS NULL
               AND c.online FOR SHARE OF c,s",
        )
        .bind(token.digest())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::Unauthenticated)?;
        if let Some(id) = who.binding_id {
            // Never upgrade a shared lock: two concurrent hints for the same
            // binding must queue and reuse one preview, not deadlock.
            sqlx::query(if propose {
                "SELECT FROM source_bindings b WHERE binding_id=$1 AND withdrawn_at IS NULL
                   AND NOT EXISTS (SELECT FROM source_withdrawals WHERE binding_id=b.binding_id) FOR UPDATE"
            } else {
                "SELECT FROM source_bindings b WHERE binding_id=$1 AND withdrawn_at IS NULL
                   AND NOT EXISTS (SELECT FROM source_withdrawals WHERE binding_id=b.binding_id) FOR SHARE"
            })
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::NotFound)?;
        }
        Ok(Site { tx, who, key })
    }
}

impl From<jobs::Error> for Error {
    fn from(value: jobs::Error) -> Self {
        match value {
            jobs::Error::Invalid => Self::Invalid,
            jobs::Error::NotFound => Self::NotFound,
            jobs::Error::Unavailable => Self::Unavailable,
            _ => Self::Conflict,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Renew {
    pub lease_epoch: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Complete {
    pub lease_epoch: i64,
    pub manifest_digest: String,
    pub batch_count: i32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FailureReport {
    pub lease_epoch: i64,
    pub category: String,
}

impl Site {
    fn lease(&self, run_id: Uuid, lease_epoch: i64) -> Lease {
        Lease {
            holder: self.who.site_id,
            run_id,
            lease_epoch,
        }
    }

    /// Reserve before mutating. A hash is sufficient for conflict detection;
    /// neither a raw credential nor the upload payload enters this ledger.
    async fn reserve(&mut self, action: &str, input: &impl Serialize) -> Result<Option<Value>> {
        let key = self.key.ok_or(Error::Invalid)?;
        let digest = Sha256::digest(serde_json::to_vec(input).map_err(|_| Error::Invalid)?);
        let inserted = sqlx::query(
            "INSERT INTO ingest_calls(site_id,action,key_hash,payload_hash)
             VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
        )
        .bind(self.who.site_id)
        .bind(action)
        .bind(key.as_slice())
        .bind(&digest[..])
        .execute(&mut *self.tx)
        .await
        .map_err(db_error)?;
        if inserted.rows_affected() == 1 {
            return Ok(None);
        }
        let old = sqlx::query_scalar(
            "SELECT result FROM ingest_calls WHERE site_id=$1 AND action=$2
                AND key_hash=$3 AND payload_hash=$4",
        )
        .bind(self.who.site_id)
        .bind(action)
        .bind(key.as_slice())
        .bind(&digest[..])
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::KeyConflict)?;
        Ok(Some(old))
    }

    async fn finish(mut self, action: &str, value: Value) -> Result<Value> {
        sqlx::query(
            "UPDATE ingest_calls SET result=$4 WHERE site_id=$1 AND action=$2 AND key_hash=$3
               AND result IS NULL",
        )
        .bind(self.who.site_id)
        .bind(action)
        .bind(self.key.ok_or(Error::Invalid)?.as_slice())
        .bind(&value)
        .execute(&mut *self.tx)
        .await
        .map_err(db_error)?;
        self.tx.commit().await.map_err(db_error)?;
        Ok(value)
    }

    pub async fn capabilities(self) -> Result<Value> {
        self.tx.commit().await.map_err(db_error)?;
        Ok(
            json!({"api_version":"1","max_items":128,"max_batch_bytes":262144,
            "site_id":self.who.site_id,"source_id":self.who.source_id}),
        )
    }

    pub async fn tracked(mut self) -> Result<Value> {
        let value = sqlx::query_scalar(
            "SELECT jsonb_strip_nulls(jsonb_build_object('binding_id',t.binding_id,'source_id',$2::text,
                'group_id',$3::text,'base_revision',t.version,'asset_ids',ARRAY(
                   SELECT entry->>'asset_id' FROM jsonb_array_elements(t.selected) entry),
                'pending',(SELECT jsonb_build_object('preview_id',p.preview_id,'manifest_digest',p.manifest_digest)
                   FROM current_previews p WHERE p.binding_id=t.binding_id AND p.selected IS NOT NULL
                     AND p.created_at>clock_timestamp()-interval '1 hour')))
             FROM tracked_revisions t WHERE t.binding_id=$1",
        )
        .bind(self.who.binding_id)
        .bind(&self.who.source_id)
        .bind(&self.who.group_id)
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        self.tx.commit().await.map_err(db_error)?;
        Ok(value)
    }

    pub async fn claim_preview(mut self) -> Result<Option<Value>> {
        let Some(binding) = self.who.binding_id else {
            return Ok(None);
        };
        let action = "claim_preview";
        if let Some(old) = self.reserve(action, &()).await? {
            let valid: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM current_previews p WHERE binding_id=$1 AND holder=$2
                  AND preview_id::text=$3 AND lease_epoch=$4 AND lease_until>clock_timestamp())",
            )
            .bind(binding)
            .bind(self.who.site_id)
            .bind(old["preview_id"].as_str())
            .bind(old["lease_epoch"].as_i64())
            .fetch_one(&mut *self.tx)
            .await
            .map_err(db_error)?;
            return if valid {
                Ok(Some(old))
            } else {
                Err(Error::Conflict)
            };
        }
        let found: Option<Value> = sqlx::query_scalar(
            "UPDATE source_previews p SET holder=$2,lease_epoch=lease_epoch+1,
               lease_until=clock_timestamp()+interval '30 seconds'
             WHERE p.binding_id=$1 AND p.selected IS NULL AND p.created_at>now()-interval '1 hour'
               AND (p.lease_until IS NULL OR p.lease_until<=clock_timestamp())
               AND EXISTS (SELECT FROM current_previews c WHERE c.preview_id=p.preview_id)
             RETURNING jsonb_build_object('preview_id',preview_id,'binding_id',binding_id,
                'lease_epoch',lease_epoch,'expires_at',lease_until,'site_id',holder,
                'group_id',$3::text,'source_id',$4::text,'mode',$5::text)",
        )
        .bind(binding)
        .bind(self.who.site_id)
        .bind(&self.who.group_id)
        .bind(&self.who.source_id)
        .bind(&self.who.mode)
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(db_error)?;
        match found {
            Some(result) => self.finish(action, result).await.map(Some),
            None => Ok(None),
        }
    }

    pub async fn claim_run(mut self) -> Result<Option<Value>> {
        let Some(binding) = self.who.binding_id else {
            return Ok(None);
        };
        let action = "claim_run";
        if let Some(old) = self.reserve(action, &()).await? {
            if old == json!({}) {
                return Ok(None);
            }
            let valid:bool=sqlx::query_scalar(
                "SELECT EXISTS (SELECT FROM active_uploads u JOIN job_runs j USING(run_id)
                  JOIN job_attempts a ON (a.run_id,a.lease_epoch)=(j.run_id,j.lease_epoch)
                  WHERE u.binding_id=$1 AND a.holder=$2 AND u.run_id::text=$3
                    AND a.lease_epoch=$4 AND j.state='uploading' AND j.lease_until>clock_timestamp())",
            ).bind(binding).bind(self.who.site_id).bind(old["run_id"].as_str())
                .bind(old["lease_epoch"].as_i64()).fetch_one(&mut *self.tx).await.map_err(db_error)?;
            return if valid {
                Ok(Some(old))
            } else {
                Err(Error::Conflict)
            };
        }
        let Some(run) =
            sqlx::query_scalar::<_, Uuid>("SELECT run_id FROM active_uploads WHERE binding_id=$1")
                .bind(binding)
                .fetch_optional(&mut *self.tx)
                .await
                .map_err(db_error)?
        else {
            return Ok(None);
        };
        let Some(claim) =
            jobs::claim_matching(&mut self.tx, Phase::Upload, self.who.site_id, Some(run)).await?
        else {
            // Persist expired-attempt accounting. A retry of this empty poll
            // must never turn into a conflict or claim somebody else's work.
            self.finish(action, json!({})).await?;
            return Ok(None);
        };
        let mut result:Value=sqlx::query_scalar(
            "SELECT jsonb_build_object('run_id',run_id,'binding_id',binding_id,'source_revision',source_revision,
                'manifest_digest',u.manifest_digest,'selected',selected,'policy_rev',policy_rev,
                'lease_epoch',j.lease_epoch,'expires_at',j.lease_until,'group_id',group_id,
                'source_id',source_id,'mode',mode)
             FROM active_uploads u JOIN job_runs j USING(run_id) WHERE run_id=$1",
        ).bind(run).fetch_optional(&mut *self.tx).await.map_err(db_error)?.ok_or(Error::Stale)?;
        result["received"] = json!(claim.progress.received);
        result["site_id"] = json!(self.who.site_id);
        self.finish(action, result).await.map(Some)
    }

    async fn scope(&mut self, run: Uuid, terminal: bool) -> Result<()> {
        sqlx::query(
            "SELECT FROM source_runs r JOIN source_previews p USING (preview_id)
             WHERE r.run_id=$1 AND p.binding_id=$2 AND ($3 OR EXISTS (
                SELECT FROM active_uploads u WHERE u.run_id=r.run_id))",
        )
        .bind(run)
        .bind(self.who.binding_id)
        .bind(terminal)
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        Ok(())
    }

    pub async fn progress(mut self, run: Uuid) -> Result<Value> {
        self.scope(run, true).await?;
        let p = jobs::progress(&mut self.tx, run).await?;
        self.tx.commit().await.map_err(db_error)?;
        Ok(json!({"state":p.state,"missing":p.missing,"received":p.received}))
    }

    pub async fn renew(mut self, run: Uuid, input: Renew) -> Result<Value> {
        self.scope(run, false).await?;
        let action = format!("renew/{run}");
        if let Some(old) = self.reserve(&action, &input).await? {
            sqlx::query(
                "SELECT FROM job_runs j JOIN job_attempts a USING (run_id,lease_epoch)
                  WHERE j.run_id=$1 AND a.holder=$2 AND j.lease_epoch=$3
                    AND j.state='uploading' AND j.lease_until>clock_timestamp()",
            )
            .bind(run)
            .bind(self.who.site_id)
            .bind(input.lease_epoch)
            .fetch_optional(&mut *self.tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::Conflict)?;
            return Ok(old);
        }
        let lease = self.lease(run, input.lease_epoch);
        jobs::renew(&mut self.tx, lease).await?;
        let result = sqlx::query_scalar(
            "SELECT jsonb_build_object('lease_epoch',lease_epoch,'expires_at',lease_until)
             FROM job_runs WHERE run_id=$1",
        )
        .bind(run)
        .fetch_one(&mut *self.tx)
        .await
        .map_err(db_error)?;
        self.finish(&action, result).await
    }

    pub async fn complete(mut self, run: Uuid, input: Complete) -> Result<()> {
        self.scope(run, true).await?;
        let action = format!("complete/{run}");
        if self.reserve(&action, &input).await?.is_some() {
            return Ok(());
        }
        self.scope(run, false).await?;
        let lease = self.lease(run, input.lease_epoch);
        jobs::complete(
            &mut self.tx,
            lease,
            input.batch_count,
            &input.manifest_digest,
        )
        .await?;
        self.finish(&action, json!({})).await?;
        Ok(())
    }

    pub async fn fail(mut self, run: Uuid, input: FailureReport) -> Result<()> {
        self.scope(run, true).await?;
        let action = format!("fail/{run}");
        if self.reserve(&action, &input).await?.is_some() {
            return Ok(());
        }
        self.scope(run, false).await?;
        let lease = self.lease(run, input.lease_epoch);
        let failure = match input.category.as_str() {
            "source_unavailable" => jobs::Failure::SourceUnavailable,
            "revision_changed" => jobs::Failure::RevisionChanged,
            "permission_denied" => jobs::Failure::PermissionDenied,
            "integrity" => jobs::Failure::Integrity,
            "invalid_input" => jobs::Failure::InvalidInput,
            _ => return Err(Error::Invalid),
        };
        jobs::fail(&mut self.tx, lease, failure).await?;
        self.finish(&action, json!({})).await?;
        Ok(())
    }
}
