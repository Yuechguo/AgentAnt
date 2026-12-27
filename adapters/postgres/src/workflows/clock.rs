//! Database time, not client clocks, fences acceptance and result commit.
//! A stopped clock delays notifications/recovery but never extends a lease.
use super::{Run, close_open, converge, record, transition};
use crate::{Database, Tx, db_error};
use ant_application::{Result, workflows::MAX_ATTEMPTS};

async fn expire(tx: &mut Tx, run: &Run) -> Result<()> {
    let (deadline, unknown) = sqlx::query_as::<_, (bool, bool)>(
        "SELECT deadline<=clock_timestamp(),EXISTS (
              SELECT FROM workflow_steps WHERE run_id=$1 AND (status='uncertain'
                 OR (holder IS NOT NULL AND (manual OR NOT replay_safe))))
         FROM workflow_runs WHERE run_id=$1",
    )
    .bind(run.run_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    if deadline {
        close_open(tx, run.run_id, "timeout").await?;
        if unknown || run.status == "paused" {
            // Never treat an ambiguous external effect as an innocuous
            // missing response, even with an allow_partial fan-in policy.
            transition(tx, run.run_id, "failed").await?;
        } else {
            converge(tx, run).await?;
        }
        return Ok(());
    }

    let changes = sqlx::query_as::<_, (String, String)>(
        "UPDATE workflow_steps SET
             status=CASE WHEN manual OR NOT replay_safe THEN 'uncertain'
                         WHEN attempts >= $2 THEN 'failed' ELSE 'pending' END,
             holder=NULL,lease_until=NULL,updated_at=clock_timestamp()
         WHERE run_id=$1 AND lease_until<=clock_timestamp() RETURNING step_id,status",
    )
    .bind(run.run_id)
    .bind(MAX_ATTEMPTS)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    for (id, status) in changes {
        let kind = if status == "pending" {
            "retry"
        } else {
            &status
        };
        record(tx, run.run_id, Some(&id), kind).await?;
    }
    converge(tx, run).await
}

impl Database {
    /// One short maintenance pass per collaboration Proxy. Multiple replicas
    /// divide due work; the notification worker needs no extra privilege.
    pub async fn workflow_tick(&self) -> Result<()> {
        let mut tx = self.0.begin().await.map_err(db_error)?;
        if sqlx::query_scalar::<_, bool>("SELECT current_setting('transaction_read_only')='on'")
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?
        {
            return tx.commit().await.map_err(db_error);
        }
        // Pausing freezes the revision, not the deadline. Leave expired
        // leases for the first tick after resume, so a final failed attempt
        // and the corresponding fan-in always happen in the same transaction.
        let due = sqlx::query_as::<_, Run>(
            "SELECT run_id,agent_id,membership_epoch,status,revision,required,allow_partial
             FROM workflow_runs WHERE status IN ('running','paused')
               AND (deadline<=statement_timestamp() OR
                    (status='running' AND run_id IN (
                       SELECT run_id FROM workflow_steps WHERE lease_until<=statement_timestamp())))
             ORDER BY deadline,run_id LIMIT 8 FOR UPDATE SKIP LOCKED",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        for run in due {
            expire(&mut tx, &run).await?;
        }
        tx.commit().await.map_err(db_error)?;
        for _ in 0..4 {
            if !self.fire_timer().await? {
                break;
            }
        }
        Ok(())
    }
}
