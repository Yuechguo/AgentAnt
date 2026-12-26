use super::{Identity, Site, db_error, jobs};
use crate::flow::valid_id;
use ant_application::{Error, Result};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    asset_id: String,
    kind: String,
    digest: String,
    locator: String,
    size_bytes: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    lease_epoch: i64,
    source_revision: String,
    manifest_digest: String,
    selected: Vec<Selection>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    binding_id: Uuid,
    base_revision: String,
    source_revision: String,
    manifest_digest: String,
    selected: Vec<Selection>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchInput {
    lease_epoch: i64,
    batch_no: i32,
    digest: String,
    content: String,
}

fn hex(s: &str) -> bool {
    s.bytes()
        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn allowed_path(entry: &Selection, site: &Identity) -> bool {
    let path = entry.locator.as_str();
    // The case is a different grant from the overlapping methods glob.
    // Recheck the authenticated site even for a hand-submitted manifest.
    if site.source_id == "triage-internal" || path == "armory/pd/core-12.md" {
        return site.source_id == "triage-internal"
            && site.group_id == "triage-core"
            && site.mode == "snapshot"
            && path == "armory/pd/core-12.md"
            && entry.asset_id == "core-12"
            && entry.kind == "method";
    }
    match (site.mode.as_str(), entry.kind.as_str()) {
        ("summary", "summary") => matches!(path, "full/summary.json" | "steady/summary.json"),
        ("snapshot", "skill") => path == "skills/window/SKILL.md",
        ("snapshot", "method" | "counterexample") => path
            .strip_prefix("armory/pd/")
            .and_then(|file| file.strip_suffix(".md"))
            .is_some_and(|stem| valid_id(stem) && !stem.starts_with('.')),
        _ => false,
    }
}

fn validate(
    site: &Identity,
    revision: &str,
    digest: &str,
    selected: &[Selection],
) -> Result<Value> {
    let mut paths = BTreeSet::new();
    if !valid_id(revision)
        || selected.len() > 128
        || (site.mode == "snapshot" && (!matches!(revision.len(), 40 | 64) || !hex(revision)))
        || !selected.windows(2).all(|w| w[0].asset_id < w[1].asset_id)
        || selected.iter().any(|e| {
            !valid_id(&e.asset_id)
                || !allowed_path(e, site)
                || !paths.insert(&e.locator)
                || !(1..=262144).contains(&e.size_bytes)
                || e.digest.len() != 64
                || !hex(&e.digest)
        })
        || selected.iter().map(|e| e.size_bytes).sum::<usize>() > 8 * 1024 * 1024
    {
        return Err(Error::Invalid);
    }
    let value = json!({"source_revision":revision,"selected":selected});
    let expected = format!("{:x}", Sha256::digest(value.to_string()));
    if digest != expected {
        return Err(Error::Conflict);
    }
    Ok(value)
}

// Validate again inside the receiving trust boundary. Filtering by the
// collector alone would permit a raw log to be smuggled into a summary.
fn summary(text: &str) -> Result<()> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Report {
        run_id: String,
        revision: String,
        metric: String,
        window: Window,
        result: f64,
        limitations: String,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Window {
        start_s: u64,
        end_s: u64,
    }
    let r: Report = serde_json::from_str(text).map_err(|_| Error::Invalid)?;
    if !valid_id(&r.run_id)
        || !valid_id(&r.revision)
        || !valid_id(&r.metric)
        || r.window.start_s >= r.window.end_s
        || !r.result.is_finite()
        || r.limitations.len() > 512
        || r.limitations.chars().any(char::is_control)
    {
        return Err(Error::Invalid);
    }
    Ok(())
}

impl Site {
    pub async fn propose(mut self, input: Change) -> Result<Value> {
        if Some(input.binding_id) != self.who.binding_id || self.who.mode != "snapshot" {
            return Err(Error::NotFound);
        }
        if !matches!(input.base_revision.len(), 40 | 64) || !hex(&input.base_revision) {
            return Err(Error::Invalid);
        }
        let value = validate(
            &self.who,
            &input.source_revision,
            &input.manifest_digest,
            &input.selected,
        )?;
        let action = "propose_revision";
        if let Some(old) = self.reserve(action, &input).await? {
            sqlx::query(
                "SELECT FROM tracked_revisions t JOIN current_previews p USING(binding_id,generation)
                  WHERE binding_id=$1 AND t.version=$2 AND p.preview_id::text=$3",
            )
            .bind(input.binding_id)
            .bind(&input.base_revision)
            .bind(old["preview_id"].as_str())
            .fetch_optional(&mut *self.tx)
            .await.map_err(db_error)?.ok_or(Error::Conflict)?;
            return Ok(old);
        }
        let preview: Option<Uuid> =
            sqlx::query_scalar("SELECT propose_revision($1,$2,$3,$4,$5,$6)")
                .bind(self.who.site_id)
                .bind(input.binding_id)
                .bind(input.base_revision)
                .bind(input.source_revision)
                .bind(input.manifest_digest)
                .bind(&value["selected"])
                .fetch_one(&mut *self.tx)
                .await
                .map_err(db_error)?;
        self.finish(
            action,
            json!({"preview_id":preview.ok_or(Error::Conflict)?}),
        )
        .await
    }

    pub async fn manifest(mut self, preview: Uuid, input: Manifest) -> Result<()> {
        if input.lease_epoch <= 0 {
            return Err(Error::Invalid);
        }
        let value = validate(
            &self.who,
            &input.source_revision,
            &input.manifest_digest,
            &input.selected,
        )?;
        let action = format!("manifest/{preview}");
        if self.reserve(&action, &input).await?.is_some() {
            return Ok(());
        }
        let accepted = sqlx::query(
            "UPDATE source_previews p SET source_revision=$5,manifest_digest=$6,selected=$7
             WHERE preview_id=$1 AND binding_id=$2 AND holder=$3 AND lease_epoch=$4
               AND lease_until>clock_timestamp() AND selected IS NULL
               AND EXISTS (SELECT FROM current_previews c WHERE c.preview_id=p.preview_id)",
        )
        .bind(preview)
        .bind(self.who.binding_id)
        .bind(self.who.site_id)
        .bind(input.lease_epoch)
        .bind(&input.source_revision)
        .bind(&input.manifest_digest)
        .bind(&value["selected"])
        .execute(&mut *self.tx)
        .await
        .map_err(db_error)?;
        if accepted.rows_affected() != 1 {
            return Err(Error::Conflict);
        }
        self.finish(&action, json!({})).await?;
        Ok(())
    }

    pub async fn batch(mut self, run: Uuid, input: BatchInput) -> Result<Value> {
        self.scope(run, false).await?;
        if !(0..128).contains(&input.batch_no) || input.content.len() > 349528 {
            return Err(Error::Invalid);
        }
        let raw = STANDARD
            .decode(&input.content)
            .map_err(|_| Error::Invalid)?;
        let text = std::str::from_utf8(&raw).map_err(|_| Error::Invalid)?;
        if text.trim().is_empty() || text.contains('\0') {
            return Err(Error::Invalid);
        }
        if self.who.mode == "summary" {
            summary(text)?;
        }
        let action = format!("batch/{run}");
        let old = self.reserve(&action, &input).await?;
        let lease = self.lease(run, input.lease_epoch);
        let receipt =
            jobs::put_batch(&mut self.tx, lease, input.batch_no, &input.digest, &raw).await?;
        if let Some(old) = old {
            return Ok(old);
        }
        let row = sqlx::query(
            "WITH selected AS (
                SELECT selected->$2::int AS e FROM active_uploads WHERE run_id=$1
             ) INSERT INTO source_objects(run_id,batch_no,asset_id,kind,locator,digest,body)
               SELECT $1,$2,e->>'asset_id',e->>'kind',e->>'locator',$3,$4 FROM selected
               WHERE e->>'digest'=$3 AND (e->>'size_bytes')::int=octet_length($4::text)
               ON CONFLICT(run_id,batch_no) DO NOTHING",
        )
        .bind(run)
        .bind(input.batch_no)
        .bind(&input.digest)
        .bind(text)
        .execute(&mut *self.tx)
        .await
        .map_err(db_error)?;
        if row.rows_affected() != 1 {
            sqlx::query("SELECT FROM source_objects WHERE run_id=$1 AND batch_no=$2 AND digest=$3 AND body=$4")
                .bind(run).bind(input.batch_no).bind(&input.digest).bind(text)
                .fetch_optional(&mut *self.tx).await.map_err(db_error)?.ok_or(Error::Conflict)?;
        }
        self.finish(&action, json!(receipt)).await
    }
}
