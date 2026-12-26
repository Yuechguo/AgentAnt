//! Completion is not publication. Build from a frozen attempt, outside DB
//! locks. When activating, check all fences again in the same transaction
//! as job publication and the compare-and-swap of the directory pointer.
use crate::{
    Database, db_error,
    jobs::{self, Phase},
};
use ant_application::{Error, Result};
use ant_ports::{Batch, Citation, Entry, Kind, Original, Version};
use sqlx::FromRow;
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(FromRow)]
struct Candidate {
    run_id: Uuid,
    binding_id: Uuid,
    group_id: String,
    source_id: String,
    source_revision: String,
    generation: i64,
    policy_rev: i64,
    readers: Vec<String>,
}

#[derive(FromRow)]
struct Document {
    asset_id: String,
    kind: String,
    sha256: Vec<u8>,
    body: String,
}

impl Candidate {
    fn validate(&self, docs: Vec<Document>) -> Result<()> {
        let batch = Batch {
            target: Version {
                group_id: self.group_id.clone(),
                source_id: self.source_id.clone(),
                revision: self.source_revision.clone(),
            },
            policy_rev: self.policy_rev as u64,
            generation: self.generation as u64,
        };
        let audience: BTreeSet<_> = self.readers.iter().cloned().collect();
        if audience.is_empty() {
            return Err(Error::NotFound);
        }
        let mut originals = Vec::with_capacity(docs.len());
        for doc in docs {
            let kind = match doc.kind.as_str() {
                "summary" => Kind::Summary,
                "skill" => Kind::ReadOnlySkill,
                "method" => Kind::Method,
                "counterexample" => Kind::Counterexample,
                _ => return Err(Error::Invalid),
            };
            let entry = Entry {
                citation: Citation {
                    version: batch.target.clone(),
                    asset_id: doc.asset_id,
                },
                kind,
                audience: audience.clone(),
                sha256: doc.sha256.try_into().map_err(|_| Error::Invalid)?,
            };
            originals.push(Original {
                entry,
                text: doc.body,
            });
        }
        ant_memory::verify_snapshot(batch, originals).map_err(|_| Error::Invalid)
    }
}

impl Database {
    pub async fn index_one(&self) -> Result<bool> {
        let mut tx = self.0.begin().await.map_err(db_error)?;
        let Some(candidate)=sqlx::query_as::<_,Candidate>(
            "SELECT u.run_id,u.binding_id,group_id,source_id,source_revision,generation,policy_rev,
                    ARRAY(SELECT a.agent_id FROM source_audience a WHERE a.binding_id=u.binding_id) AS readers
             FROM active_uploads u JOIN job_runs j USING(run_id)
             WHERE (j.state='staged' AND j.ready_at<=clock_timestamp())
                OR (j.state='indexing' AND j.lease_until<=clock_timestamp())
             ORDER BY j.ready_at,j.run_id LIMIT 1 FOR UPDATE OF j SKIP LOCKED",
        ).fetch_optional(&mut *tx).await.map_err(db_error)? else {return Ok(false);};
        let run = candidate.run_id;
        let Some(claim) =
            jobs::claim_matching(&mut tx, Phase::Index, Uuid::new_v4(), Some(run)).await?
        else {
            tx.commit().await.map_err(db_error)?;
            return Ok(false);
        };
        let docs=sqlx::query_as::<_,Document>(
            "SELECT o.asset_id,o.kind,decode(b.digest,'hex') AS sha256,o.body
             FROM source_objects o JOIN job_batches b USING(run_id,batch_no)
             WHERE run_id=$1 AND b.received_epoch IS NOT NULL AND b.digest=o.digest ORDER BY batch_no",
        ).bind(run).fetch_all(&mut *tx).await.map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        let binding = candidate.binding_id;
        let count = claim.progress.batch_count;
        let valid = tokio::task::spawn_blocking(move || {
            docs.len() == count as usize && candidate.validate(docs).is_ok()
        })
        .await
        .map_err(|_| Error::Unavailable)?;
        let mut tx = self.0.begin().await.map_err(db_error)?;
        if !valid {
            jobs::fail(&mut tx, claim.lease, jobs::Failure::Integrity).await?;
            tx.commit().await.map_err(db_error)?;
            return Ok(true);
        }
        // Source authority -> binding -> run. A competing withdrawal or
        // policy change wins if it committed before this authorization check.
        sqlx::query(
            "SELECT FROM source_catalog c JOIN source_bindings b USING (workspace_id,group_id,source_id)
             WHERE b.binding_id=$1 FOR SHARE OF c",
        ).bind(binding).fetch_one(&mut *tx).await.map_err(db_error)?;
        sqlx::query("SELECT FROM source_bindings WHERE binding_id=$1 FOR UPDATE")
            .bind(binding)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
        let sealed = sqlx::query(
            "INSERT INTO published_versions(workspace_id,group_id,source_id,version,run_id)
             SELECT workspace_id,group_id,source_id,source_revision,run_id
             FROM active_uploads WHERE run_id=$1 AND binding_id=$2 ON CONFLICT DO NOTHING",
        )
        .bind(run)
        .bind(binding)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        if sealed.rows_affected() == 0 {
            jobs::fail(&mut tx, claim.lease, jobs::Failure::PermissionDenied).await?;
        } else {
            jobs::publish(
                &mut tx,
                claim.lease,
                claim.resource_id.ok_or(Error::Unavailable)?,
            )
            .await?;
            let switched = sqlx::query(
                "UPDATE source_bindings b SET published=$1 FROM active_uploads u
                 WHERE u.run_id=$1 AND b.binding_id=u.binding_id AND b.generation=u.generation
                   AND b.published IS NOT DISTINCT FROM u.previous_run",
            )
            .bind(run)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            if switched.rows_affected() != 1 {
                return Err(Error::Stale);
            }
        }
        tx.commit().await.map_err(db_error)?;
        Ok(true)
    }

    /// Retain no duplicate textual copies in this lab store. Erasure only
    /// touches closed/expired runs or a publication no longer referenced.
    pub async fn sweep_sources(&self) -> Result<()> {
        let mut tx = self.0.begin().await.map_err(db_error)?;
        let obsolete: Vec<Uuid> = sqlx::query_scalar(
            "SELECT r.run_id FROM source_runs r JOIN job_runs j USING(run_id)
             JOIN source_previews p USING(preview_id) JOIN source_bindings b USING(binding_id)
             JOIN source_catalog c USING(workspace_id,group_id,source_id)
             WHERE j.state IN ('queued','uploading','staged','indexing')
              AND (r.expires_at<=clock_timestamp() OR b.withdrawn_at IS NOT NULL
                 OR p.generation<>b.generation
                 OR (c.online AND NOT EXISTS (SELECT FROM active_uploads u WHERE u.run_id=r.run_id))
                 OR EXISTS (
                     SELECT FROM source_withdrawals w WHERE w.binding_id=b.binding_id))
             LIMIT 32 FOR UPDATE OF j SKIP LOCKED",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        for run in obsolete {
            jobs::cancel(&mut tx, run).await?;
        }
        sqlx::query(
            "WITH trash AS (
               SELECT o.run_id,o.batch_no FROM source_objects o JOIN source_runs r USING(run_id)
               JOIN job_runs j USING(run_id) JOIN source_previews p USING(preview_id)
               JOIN source_bindings b USING(binding_id)
               JOIN source_catalog c USING(workspace_id,group_id,source_id)
               WHERE j.state IN ('cancelled','failed') OR (j.state='published' AND
                 (b.published IS DISTINCT FROM o.run_id OR b.withdrawn_at IS NOT NULL
                   OR r.expires_at<=clock_timestamp()
                   OR (c.online AND NOT EXISTS (SELECT FROM source_audience a
                        WHERE a.binding_id=b.binding_id))
                   OR EXISTS (SELECT FROM source_withdrawals w WHERE w.binding_id=b.binding_id)))
               LIMIT 256)
             DELETE FROM source_objects o USING trash t WHERE (o.run_id,o.batch_no)=(t.run_id,t.batch_no)",
        ).execute(&mut *tx).await.map_err(db_error)?;
        jobs::reconcile(&mut tx).await?;
        tx.commit().await.map_err(db_error)
    }
}
