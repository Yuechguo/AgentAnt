use super::{
    AssetRef, Error, Flow, Result, audience, db_error, desk, enabled, evidence, lock_origins,
    plain, valid_id,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    basis: AssetRef,
    support_group_id: String,
    readers: Vec<String>,
    approved: bool,
    ttl_seconds: i32,
    case: PublicCase,
}

// This allowlist is the entire public document. Never derive fields from
// an internal object or serialize the Release envelope as public content.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PublicCase {
    evidence: AssetRef,
    symptom: String,
    product_version: String,
    environment: String,
    reproduction: String,
    cause_status: String,
    cause: String,
    steps: Vec<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    fix: Option<String>,
    verification: String,
    counterexample: String,
    maintainer: String,
}

impl Release {
    fn validate(&self, origin: &str) -> Result<()> {
        let c = &self.case;
        if !self.approved
            || !valid_id(&self.support_group_id)
            || self.support_group_id == origin
            || !audience(&self.readers)
            || self.readers.len() < 2
            || !(1..=604_800).contains(&self.ttl_seconds)
            || !valid_id(&self.basis.source_id)
            || !valid_id(&self.basis.asset_id)
            || !valid_id(&self.basis.version)
            || !evidence(&c.evidence)
            || c.evidence.asset_id == self.basis.asset_id
            || !valid_id(&c.product_version)
            || !(1..=8).contains(&c.steps.len())
            || !plain(&c.maintainer, 128)
            || !matches!(
                (c.cause_status.as_str(), &c.fix),
                ("verified", Some(_)) | ("hypothesis", None)
            )
        {
            return Err(Error::Invalid);
        }
        // Reject obvious paths, links, credentials and provenance. This is
        // defense in depth, not a substitute for the owner's redaction.
        let forbidden = [
            "customer",
            "internal",
            "private",
            "bearer ",
            "password",
            "secret",
            "客户",
            "密钥",
            &self.basis.source_id,
            &self.basis.asset_id,
            &self.basis.version,
            origin,
        ];
        for text in [
            &c.symptom,
            &c.product_version,
            &c.environment,
            &c.reproduction,
            &c.cause,
            &c.verification,
            &c.counterexample,
            &c.maintainer,
            &c.evidence.asset_id,
            &c.evidence.version,
        ]
        .into_iter()
        .chain(&c.steps)
        .chain(&c.fix)
        {
            let lower = text.to_lowercase();
            if !plain(text, 512)
                || forbidden
                    .iter()
                    .any(|term| lower.contains(&term.to_lowercase()))
            {
                return Err(Error::Invalid);
            }
        }
        Ok(())
    }
}

pub async fn publish(mut f: Flow, input: Release) -> Result<Value> {
    enabled()?;
    f.require_owner().await?;
    let a = f.actor.clone();
    input.validate(&a.group_id)?;
    let group = &input.support_group_id;
    let pin = &input.basis;
    sqlx::query(
        "SELECT FROM triage_publishers WHERE workspace_id=$1 AND group_id=$2
           AND origin_group_id=$3 AND source_id=$4 AND agent_id=$5 AND membership_epoch=$6 AND enabled",
    )
    .bind(&a.workspace_id).bind(group).bind(&a.group_id).bind(&pin.source_id)
    .bind(&a.agent_id).bind(a.membership_epoch)
    .fetch_optional(&mut *f.tx).await.map_err(db_error)?.ok_or(Error::NotFound)?;
    desk(&mut f, Some(group), true).await?;
    lock_origins(&mut f, Some(group)).await?;
    let (binding, run, digest) = sqlx::query_as::<_, (Uuid, Uuid, String)>(
        "SELECT a.binding_id,a.run_id,a.digest FROM readable_assets a
           JOIN source_bindings b ON b.binding_id=a.binding_id
           JOIN source_catalog c ON (c.workspace_id,c.group_id,c.source_id)
               =(a.workspace_id,a.group_id,a.source_id)
          WHERE a.workspace_id=$1 AND a.group_id=$2 AND a.agent_id=$3 AND a.membership_epoch=$4
            AND a.source_id=$5 AND a.asset_id=$6 AND a.version=$7 AND c.owner_id=$8
            AND b.task_id IS NULL AND a.kind<>'skill'
            AND (SELECT count(*) FROM current_bindings WHERE workspace_id=$1 AND group_id=$9
                  AND agent_id=ANY($10::text[]))=cardinality($10)",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&pin.source_id)
    .bind(&pin.asset_id)
    .bind(&pin.version)
    .bind(&a.owner_id)
    .bind(group)
    .bind(&input.readers)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    if let Some(old) = f
        .reserve("publish_triage", "triage/releases", &input)
        .await?
    {
        sqlx::query(
            "SELECT FROM live_triage_releases r JOIN triage_readers t USING (workspace_id,group_id,release_id)
               JOIN current_bindings b USING (workspace_id,group_id,agent_id,membership_epoch)
              WHERE r.workspace_id=$1 AND r.group_id=$2 AND r.release_id::text=$3 AND b.agent_id=ANY($4::text[])
              GROUP BY r.release_id HAVING count(*)=cardinality($4)",
        )
        .bind(&a.workspace_id).bind(group).bind(old["release_id"].as_str()).bind(&input.readers)
        .fetch_optional(&mut *f.tx).await.map_err(db_error)?.ok_or(Error::NotFound)?;
        return f.finish(old).await;
    }
    // Replacement and new reader grants commit together. A conflicting
    // version, changed audience or failed audit rolls back the stop as well.
    sqlx::query(
        "UPDATE triage_releases SET stopped_at=clock_timestamp()
          WHERE workspace_id=$1 AND group_id=$2 AND origin_group_id=$3 AND source_id=$4
            AND agent_id=$5 AND membership_epoch=$6 AND asset_id=$7 AND case_id=$8 AND stopped_at IS NULL",
    )
    .bind(&a.workspace_id).bind(group).bind(&a.group_id).bind(&pin.source_id)
    .bind(&a.agent_id).bind(a.membership_epoch).bind(&pin.asset_id).bind(&input.case.evidence.asset_id)
    .execute(&mut *f.tx).await.map_err(db_error)?;
    let (id, expires) = sqlx::query_as::<_, (Uuid, i64)>(
        "INSERT INTO triage_releases (workspace_id,group_id,origin_group_id,source_id,agent_id,
               membership_epoch,asset_id,version,binding_id,run_id,digest,public_case,expires_at)
         SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,
                least(s.expires_at,clock_timestamp()+$13::integer*interval '1 second')
           FROM source_runs s WHERE s.run_id=$10 AND s.expires_at>clock_timestamp()
            AND (SELECT count(*) FROM triage_releases WHERE workspace_id=$1 AND group_id=$2
                   AND stopped_at IS NULL AND expires_at>clock_timestamp())<32
         ON CONFLICT DO NOTHING RETURNING release_id,floor(extract(epoch FROM expires_at))::bigint",
    )
    .bind(&a.workspace_id)
    .bind(group)
    .bind(&a.group_id)
    .bind(&pin.source_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&pin.asset_id)
    .bind(&pin.version)
    .bind(binding)
    .bind(run)
    .bind(digest)
    .bind(sqlx::types::Json(&input.case))
    .bind(input.ttl_seconds)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Conflict)?;
    let count = sqlx::query(
        "INSERT INTO triage_readers
         SELECT b.workspace_id,b.group_id,r.release_id,b.agent_id,b.membership_epoch
           FROM current_bindings b JOIN live_triage_releases r USING (workspace_id,group_id)
          WHERE b.workspace_id=$1 AND b.group_id=$2 AND r.release_id=$3 AND b.agent_id=ANY($4)",
    )
    .bind(&a.workspace_id)
    .bind(group)
    .bind(id)
    .bind(&input.readers)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?
    .rows_affected();
    if count != input.readers.len() as u64 {
        return Err(Error::NotFound);
    }
    f.finish(json!({"status":"published","release_id":id,"expires_at":expires}))
        .await
}

pub async fn withdraw(mut f: Flow, id: Uuid) -> Result<Value> {
    enabled()?;
    f.require_owner().await?;
    let a = f.actor.clone();
    // The original approving owner may retire even an already paused edition.
    let group: String = sqlx::query_scalar(
        "SELECT group_id FROM triage_releases WHERE workspace_id=$1 AND origin_group_id=$2
           AND agent_id=$3 AND membership_epoch=$4 AND release_id=$5",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    desk(&mut f, Some(&group), true).await?;
    let target = format!("triage/releases/{id}");
    if let Some(old) = f.reserve("withdraw_triage", &target, &id).await? {
        return f.finish(old).await;
    }
    sqlx::query(
        "UPDATE triage_releases SET stopped_at=clock_timestamp()
                 WHERE workspace_id=$1 AND group_id=$2 AND release_id=$3 AND stopped_at IS NULL",
    )
    .bind(&a.workspace_id)
    .bind(&group)
    .bind(id)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    f.finish(json!({"status":"withdrawn","release_id":id}))
        .await
}
