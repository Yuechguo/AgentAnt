//! Two-phase PostgreSQL scheduling. Ingest claims pin a preauthorized
//! run ID; RLS also isolates the lab scheduler from the import queue.
//!
//! The caller owns a short READ COMMITTED transaction per operation, commits
//! before acknowledging, and rolls back on error. Never hold it during work.
//! Mutations lock the run first, then its attempt, slots and private resources.

use serde::{Deserialize, Serialize};
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
pub type Result<T> = std::result::Result<T, Error>;

const LEASE_SECONDS: i32 = 30;
const MAX_ATTEMPTS: i32 = 3;
const MAX_BATCHES: usize = 128;
const MAX_BATCH_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Error {
    Invalid,
    NotFound,
    Conflict,
    Incomplete,
    StaleLease,
    Terminal,
    Unavailable,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "job: {self:?}")
    }
}

impl std::error::Error for Error {}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        super::db_error(error);
        Self::Unavailable
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Upload,
    Index,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    SourceUnavailable,
    PermissionDenied,
    RevisionChanged,
    Integrity,
    InvalidInput,
    /// The upstream status check was inconclusive. Never replay or sweep it.
    OutcomeUnknown,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lease {
    pub run_id: Uuid,
    pub holder: Uuid,
    pub lease_epoch: i64,
}

#[derive(Serialize)]
pub struct Claim {
    pub lease: Lease,
    pub expires_at_us: i64,
    /// Only an index attempt has a private, non-published resource.
    pub resource_id: Option<Uuid>,
    pub progress: Progress,
}

#[derive(Serialize, Deserialize)]
pub struct BatchReceipt {
    pub batch_no: i32,
    pub digest: String,
}

#[derive(FromRow, Serialize)]
pub struct Progress {
    pub state: String,
    pub manifest_digest: String,
    pub batch_count: i32,
    pub attempts: i32,
    pub last_failure: Option<String>,
    pub retry_at_us: Option<i64>,
    #[sqlx(json)]
    pub received: Vec<BatchReceipt>,
    pub missing: Vec<i32>,
    pub result_id: Option<Uuid>,
}

/// The synthetic manifest is SHA-256 of the ordered, fixed-width hex digests.
/// Only the trusted scheduler supplies the expected slots, never an uploader.
pub async fn enqueue(tx: &mut Tx<'_>, run_id: Uuid, digests: &[String]) -> Result<Progress> {
    if run_id.is_nil() || digests.len() > MAX_BATCHES || digests.iter().any(|d| !valid_digest(d)) {
        return Err(Error::Invalid);
    }
    let created = sqlx::query(
        "INSERT INTO job_runs (run_id,manifest_digest,batch_count)
         VALUES ($1,encode(sha256(convert_to(array_to_string($2::text[],''),'UTF8')),'hex'),
                 cardinality($2)) ON CONFLICT (run_id) DO NOTHING",
    )
    .bind(run_id)
    .bind(digests)
    .execute(&mut **tx)
    .await?;
    if created.rows_affected() == 1 {
        sqlx::query(
            "INSERT INTO job_batches (run_id,batch_no,digest)
             SELECT $1,n-1,digest FROM unnest($2::text[]) WITH ORDINALITY AS b(digest,n)",
        )
        .bind(run_id)
        .bind(digests)
        .execute(&mut **tx)
        .await?;
    } else {
        // A fresh snapshot sees the concurrent winner, even for an empty run.
        let pinned: Vec<String> =
            sqlx::query_scalar("SELECT digest FROM job_batches WHERE run_id=$1 ORDER BY batch_no")
                .bind(run_id)
                .fetch_all(&mut **tx)
                .await?;
        if pinned != digests {
            return Err(Error::Conflict);
        }
    }
    progress(tx, run_id).await
}

fn valid_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || b"abcdef".contains(&b))
}

/// One snapshot, including holes below the highest received number. A temporary
/// resource never appears as a result, even while its owner is still active.
pub async fn progress(tx: &mut Tx<'_>, run_id: Uuid) -> Result<Progress> {
    sqlx::query_as(
        "SELECT state,manifest_digest,batch_count,attempts,last_failure,
                CASE WHEN state IN ('queued','staged') AND last_failure='source_unavailable'
                     THEN (extract(epoch FROM ready_at)*1000000)::bigint END AS retry_at_us,
                COALESCE((SELECT jsonb_agg(jsonb_build_object('batch_no',batch_no,'digest',digest)
                                           ORDER BY batch_no)
                          FROM job_batches WHERE run_id=$1 AND received_epoch IS NOT NULL),
                         '[]'::jsonb) AS received,
                ARRAY(SELECT batch_no FROM job_batches
                      WHERE run_id=$1 AND received_epoch IS NULL ORDER BY batch_no) AS missing,
                (SELECT resource_id FROM job_results JOIN job_resources USING (run_id,lease_epoch)
                 WHERE run_id=$1) AS result_id
         FROM job_runs WHERE run_id=$1",
    )
    .bind(run_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)
}

/// Crashed workers consume the same bounded phase budget as reported failures.
/// A poll closes a bounded number of expired attempts before seeking ready work.
pub async fn claim(tx: &mut Tx<'_>, phase: Phase, holder: Uuid) -> Result<Option<Claim>> {
    claim_matching(tx, phase, holder, None).await
}

pub(crate) async fn claim_matching(
    tx: &mut Tx<'_>,
    phase: Phase,
    holder: Uuid,
    only: Option<Uuid>,
) -> Result<Option<Claim>> {
    if holder.is_nil() {
        return Err(Error::Invalid);
    }
    let (ready, active) = match phase {
        Phase::Upload => ("queued", "uploading"),
        Phase::Index => ("staged", "indexing"),
    };
    sqlx::query(
        "WITH expired AS (
             SELECT run_id FROM job_runs WHERE state=$1 AND lease_until<=statement_timestamp()
               AND ($4::uuid IS NULL OR run_id=$4)
             ORDER BY lease_until,run_id LIMIT 32 FOR UPDATE SKIP LOCKED
         ), closed AS (
             UPDATE job_runs j SET state=CASE WHEN attempts >= $3 THEN 'failed' ELSE $2 END,
                    lease_until=NULL,ready_at=clock_timestamp(),last_failure='lease_expired'
             FROM expired e WHERE j.run_id=e.run_id RETURNING j.run_id,j.lease_epoch
         )
         UPDATE job_attempts a SET outcome='lease_expired',finished_at=clock_timestamp()
         FROM closed c WHERE (a.run_id,a.lease_epoch)=(c.run_id,c.lease_epoch)",
    )
    .bind(active)
    .bind(ready)
    .bind(MAX_ATTEMPTS)
    .bind(only)
    .execute(&mut **tx)
    .await?;
    let granted = sqlx::query_as::<_, (Uuid, i64, i64)>(
        "UPDATE job_runs SET state=$2,lease_epoch=lease_epoch+1,attempts=attempts+1,
                lease_until=clock_timestamp()+$3::int * interval '1 second'
         WHERE run_id=(
             SELECT run_id FROM job_runs WHERE state=$1 AND ready_at<=statement_timestamp()
               AND ($4::uuid IS NULL OR run_id=$4)
             ORDER BY ready_at,run_id LIMIT 1 FOR UPDATE SKIP LOCKED
         )
         RETURNING run_id,lease_epoch,(extract(epoch FROM lease_until)*1000000)::bigint",
    )
    .bind(ready)
    .bind(active)
    .bind(LEASE_SECONDS)
    .bind(only)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((run_id, lease_epoch, expires_at_us)) = granted else {
        return Ok(None);
    };
    sqlx::query("INSERT INTO job_attempts (run_id,lease_epoch,holder,phase) VALUES ($1,$2,$3,$4)")
        .bind(run_id)
        .bind(lease_epoch)
        .bind(holder)
        .bind(active)
        .execute(&mut **tx)
        .await?;
    let resource_id = match phase {
        Phase::Upload => None,
        Phase::Index => Some(
            sqlx::query_scalar(
                "INSERT INTO job_resources (run_id,lease_epoch) VALUES ($1,$2) RETURNING resource_id",
            )
            .bind(run_id)
            .bind(lease_epoch)
            .fetch_one(&mut **tx)
            .await?,
        ),
    };
    Ok(Some(Claim {
        lease: Lease {
            run_id,
            holder,
            lease_epoch,
        },
        expires_at_us,
        resource_id,
        progress: progress(tx, run_id).await?,
    }))
}

async fn lock_run(tx: &mut Tx<'_>, run_id: Uuid) -> Result<String> {
    sqlx::query_scalar("SELECT state FROM job_runs WHERE run_id=$1 FOR UPDATE")
        .bind(run_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::NotFound)
}

#[derive(FromRow)]
struct Attempt {
    state: String,
    attempts: i32,
    live: bool,
    outcome: Option<String>,
}

async fn attempt(tx: &mut Tx<'_>, lease: Lease) -> Result<Attempt> {
    // Acquire the lock *before* evaluating the wall clock. An earlier check can
    // pass and then spend the entire remaining lease waiting for this row.
    lock_run(tx, lease.run_id).await?;
    sqlx::query_as(
        "SELECT j.state,j.attempts,a.outcome,
                j.lease_epoch=a.lease_epoch AND j.state=a.phase AND a.outcome IS NULL
                  AND j.lease_until>clock_timestamp() AS live
         FROM job_runs j JOIN job_attempts a USING (run_id)
         WHERE j.run_id=$1 AND a.lease_epoch=$2 AND a.holder=$3",
    )
    .bind(lease.run_id)
    .bind(lease.lease_epoch)
    .bind(lease.holder)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::StaleLease)
}

pub async fn renew(tx: &mut Tx<'_>, lease: Lease) -> Result<i64> {
    if !attempt(tx, lease).await?.live {
        return Err(Error::StaleLease);
    }
    sqlx::query_scalar(
        "UPDATE job_runs SET lease_until=clock_timestamp()+$3::int * interval '1 second'
         WHERE run_id=$1 AND lease_epoch=$2 AND lease_until>clock_timestamp()
         RETURNING (extract(epoch FROM lease_until)*1000000)::bigint",
    )
    .bind(lease.run_id)
    .bind(lease.lease_epoch)
    .bind(LEASE_SECONDS)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::StaleLease)
}

/// Verify the actual synthetic bytes, including on a replay. Store no body and
/// never replace the first accepted epoch with that of a retry.
pub async fn put_batch(
    tx: &mut Tx<'_>,
    lease: Lease,
    batch_no: i32,
    digest: &str,
    bytes: &[u8],
) -> Result<BatchReceipt> {
    if !valid_digest(digest) || !(1..=MAX_BATCH_BYTES).contains(&bytes.len()) {
        return Err(Error::Invalid);
    }
    let a = attempt(tx, lease).await?;
    if !a.live || a.state != "uploading" {
        return Err(Error::StaleLease);
    }
    let (expected, matches, received) = sqlx::query_as::<_, (String, bool, bool)>(
        "SELECT digest, digest=encode(sha256($3::bytea),'hex'), received_epoch IS NOT NULL
         FROM job_batches WHERE run_id=$1 AND batch_no=$2",
    )
    .bind(lease.run_id)
    .bind(batch_no)
    .bind(bytes)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Invalid)?;
    if expected != digest || !matches {
        return Err(Error::Conflict);
    }
    if !received {
        let written = sqlx::query(
            "UPDATE job_batches b SET received_epoch=$3 FROM job_runs j
             WHERE b.run_id=$1 AND b.batch_no=$2 AND b.received_epoch IS NULL
               AND j.run_id=b.run_id AND j.lease_epoch=$3 AND j.lease_until>clock_timestamp()",
        )
        .bind(lease.run_id)
        .bind(batch_no)
        .bind(lease.lease_epoch)
        .execute(&mut **tx)
        .await?;
        if written.rows_affected() != 1 {
            return Err(Error::StaleLease);
        }
    }
    Ok(BatchReceipt {
        batch_no,
        digest: expected,
    })
}

/// The run is already locked and the holder checked. Recheck the deadline at
/// the transition itself. Only successful staging resets the phase budget.
async fn finish(tx: &mut Tx<'_>, lease: Lease, next: &str, failure: Option<&str>) -> Result<()> {
    let closed = sqlx::query(
        "WITH ended AS (
             UPDATE job_runs SET state=$3,lease_until=NULL,last_failure=$4,
                    attempts=CASE WHEN $3='staged' AND $4::text IS NULL THEN 0 ELSE attempts END,
                    ready_at=clock_timestamp() +
                      CASE WHEN $3 IN ('queued','staged') AND $4 IS NOT NULL
                           THEN interval '5 seconds' * power(2.0,attempts-1) * (1+random()/4)
                           ELSE interval '0' END
             WHERE run_id=$1 AND lease_epoch=$2 AND lease_until>clock_timestamp()
             RETURNING run_id,lease_epoch
         )
         UPDATE job_attempts a SET outcome=COALESCE($4,$3),finished_at=clock_timestamp()
         FROM ended e WHERE (a.run_id,a.lease_epoch)=(e.run_id,e.lease_epoch)",
    )
    .bind(lease.run_id)
    .bind(lease.lease_epoch)
    .bind(next)
    .bind(failure)
    .execute(&mut **tx)
    .await?;
    if closed.rows_affected() != 1 {
        return Err(Error::StaleLease);
    }
    Ok(())
}

pub async fn complete(
    tx: &mut Tx<'_>,
    lease: Lease,
    batch_count: i32,
    manifest_digest: &str,
) -> Result<()> {
    let a = attempt(tx, lease).await?;
    let replay = a.outcome.as_deref() == Some("staged")
        && matches!(a.state.as_str(), "staged" | "indexing" | "published");
    if !replay && (!a.live || a.state != "uploading") {
        return Err(Error::StaleLease);
    }
    let ledger = progress(tx, lease.run_id).await?;
    if ledger.batch_count != batch_count || ledger.manifest_digest != manifest_digest {
        return Err(Error::Conflict);
    }
    if !ledger.missing.is_empty() || ledger.received.len() != batch_count as usize {
        return Err(Error::Incomplete);
    }
    if !replay {
        finish(tx, lease, "staged", None).await?;
    }
    Ok(())
}

/// Synthetic index callback. The caller cannot nominate an older attempt's
/// resource. A duplicate of the winning callback only reads the same receipt.
pub async fn publish(tx: &mut Tx<'_>, lease: Lease, resource_id: Uuid) -> Result<Uuid> {
    let a = attempt(tx, lease).await?;
    let replay = a.outcome.as_deref() == Some("published") && a.state == "published";
    if !replay && (!a.live || a.state != "indexing") {
        return Err(Error::StaleLease);
    }
    let own: Option<Uuid> = sqlx::query_scalar(
        "SELECT resource_id FROM job_resources WHERE run_id=$1 AND lease_epoch=$2",
    )
    .bind(lease.run_id)
    .bind(lease.lease_epoch)
    .fetch_optional(&mut **tx)
    .await?;
    if own != Some(resource_id) {
        return Err(Error::Conflict);
    }
    if !replay {
        finish(tx, lease, "published", None).await?;
        sqlx::query("INSERT INTO job_results (run_id,lease_epoch) VALUES ($1,$2)")
            .bind(lease.run_id)
            .bind(lease.lease_epoch)
            .execute(&mut **tx)
            .await?;
    }
    Ok(resource_id)
}

/// Only a known-safe transient failure is eligible for replay.
pub async fn fail(tx: &mut Tx<'_>, lease: Lease, failure: Failure) -> Result<()> {
    let a = attempt(tx, lease).await?;
    if !a.live {
        return Err(Error::StaleLease);
    }
    let (next, code) = match failure {
        Failure::SourceUnavailable => {
            let next = if a.attempts >= MAX_ATTEMPTS {
                "failed"
            } else if a.state == "uploading" {
                "queued"
            } else {
                "staged"
            };
            (next, "source_unavailable")
        }
        Failure::PermissionDenied => ("failed", "permission_denied"),
        Failure::RevisionChanged => ("failed", "revision_changed"),
        Failure::Integrity => ("failed", "integrity"),
        Failure::InvalidInput => ("failed", "invalid_input"),
        Failure::OutcomeUnknown => ("needs_review", "outcome_unknown"),
    };
    finish(tx, lease, next, Some(code)).await
}

/// Control-plane cancellation does not need the executor's lease. Publication
/// and unresolved external outcomes cannot be undone by cancellation.
pub async fn cancel(tx: &mut Tx<'_>, run_id: Uuid) -> Result<()> {
    match lock_run(tx, run_id).await?.as_str() {
        "cancelled" => return Ok(()),
        "published" | "failed" | "needs_review" => return Err(Error::Terminal),
        _ => {}
    }
    sqlx::query(
        "WITH stopped AS (
             UPDATE job_runs SET state='cancelled',lease_until=NULL WHERE run_id=$1
             RETURNING run_id,lease_epoch
         )
         UPDATE job_attempts a SET outcome='cancelled',finished_at=clock_timestamp()
         FROM stopped s WHERE (a.run_id,a.lease_epoch)=(s.run_id,s.lease_epoch) AND a.outcome IS NULL",
    )
    .bind(run_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Delete only confirmed orphans in this synthetic resource store. The run
/// lock serializes with renewal, cancellation, result publication and review.
pub async fn reconcile(tx: &mut Tx<'_>) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "WITH candidates AS (
             SELECT r.run_id,r.lease_epoch FROM job_runs j JOIN job_resources r USING (run_id)
             WHERE (r.retain_until IS NULL OR r.retain_until<=statement_timestamp())
               AND NOT EXISTS (SELECT FROM job_results p
                               WHERE (p.run_id,p.lease_epoch)=(r.run_id,r.lease_epoch))
               AND NOT (j.lease_epoch=r.lease_epoch AND
                        (j.state IN ('published','needs_review') OR
                         (j.state='indexing' AND j.lease_until>statement_timestamp())))
             ORDER BY r.run_id,r.lease_epoch LIMIT 64 FOR UPDATE OF j SKIP LOCKED
         )
         DELETE FROM job_resources r USING candidates c
         WHERE (r.run_id,r.lease_epoch)=(c.run_id,c.lease_epoch)
           AND (r.retain_until IS NULL OR r.retain_until<=statement_timestamp())
         RETURNING r.resource_id",
    )
    .fetch_all(&mut **tx)
    .await?)
}
