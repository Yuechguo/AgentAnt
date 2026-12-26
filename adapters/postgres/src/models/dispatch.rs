use super::{
    Capture, Policy, policy,
    records::{Lookup, publication, redact},
};
use crate::{
    db_error,
    flow::{AssetRef, Flow},
};
use ant_application::{Error, Hash, Result};
use ant_ports::Usage;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    excerpt: String,
    asset: Option<AssetRef>,
}

pub struct Dispatch<'a> {
    pub origin: Hash,
    pub key_hash: Hash,
    pub message: &'a str,
    pub max_tokens: u16,
    pub capture: Option<Capture>,
    pub context: Option<&'a Context>,
}

/// Not Clone: only the dispatcher can consume a particular debit for settlement.
pub struct Ticket {
    pub group: String,
    pub subject: String,
    session_id: Uuid,
    request_id: Uuid,
    version: i64,
    policy_rev: i64,
    origin: Hash,
    capture: Capture,
    label: Option<i16>,
    approval: Option<Uuid>,
    started_ms: i64,
    debit: i64,
    day: i64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Completed,
    Cancelled,
    Interrupted,
    Failed,
    Limited,
    Timeout,
}

impl Outcome {
    fn name(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
            Self::Failed => "failed",
            Self::Limited => "limited",
            Self::Timeout => "timeout",
        }
    }
}

/// A live completion is neither a replayable collaboration command nor a
/// public audit event. Its opaque, single-use fence and aggregate worst-case
/// debit commit together before network I/O. This also covers capture=off.
pub async fn admit(mut f: Flow, input: Dispatch<'_>) -> Result<Ticket> {
    let p = policy(&mut f, false).await?.ok_or(Error::Forbidden)?;
    if !p.enabled(&input.origin) {
        return Err(Error::Forbidden);
    }
    if !(5..=4096).contains(&input.message.len())
        || input
            .message
            .strip_prefix("lab:")
            .is_none_or(|s| s.trim().is_empty())
        || input
            .message
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        || !(1..=512).contains(&input.max_tokens)
        || input.context.is_some_and(|c| c.excerpt.len() > 256)
    {
        return Err(Error::Invalid);
    }
    let mut capture = p
        .effective()
        .min(input.capture.unwrap_or(Capture::TraceContext));
    let mut approval = None;
    if let Some(asset) = input.context.and_then(|c| c.asset.as_ref()) {
        let pin = publication(&mut f, Lookup::Reference(asset))
            .await?
            .ok_or(Error::Forbidden)?;
        approval = Some(pin.approval_id);
        capture = capture.min(Capture::level(pin.capture_max));
    }
    let label = input
        .context
        .filter(|_| capture == Capture::TraceContext)
        .and_then(|c| redact(input.message, &c.excerpt));

    let fence = Sha256::new()
        .chain_update(f.session_id.as_bytes())
        .chain_update(input.key_hash)
        .finalize();
    let started_ms: i64 = sqlx::query_scalar(
        "WITH expired AS (
             DELETE FROM model_fences WHERE fence IN (
                SELECT fence FROM model_fences WHERE expires_at<=statement_timestamp()
                 ORDER BY expires_at LIMIT 64)
         )
         INSERT INTO model_fences (fence,expires_at)
         SELECT $1,date_trunc('hour',expires_at)+interval '1 hour'
           FROM current_sessions WHERE session_id=$2
         ON CONFLICT DO NOTHING RETURNING floor(extract(epoch FROM clock_timestamp())*1000)::bigint",
    )
    .bind(&fence[..])
    .bind(f.session_id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Conflict)?;
    // Synthetic conservative bound: a token per UTF-8 byte plus framing
    // and the requested completion ceiling. Never estimate actual usage.
    let debit = input.message.len() as i64 + 32 + i64::from(input.max_tokens);
    let day = started_ms / 86_400_000;
    if debit > i64::from(p.tokens_per_day) {
        return Err(Error::Limited);
    }
    let a = &f.actor;
    sqlx::query(
        "INSERT INTO model_meter AS m (workspace_id,group_id,day_no,minute_no,requests,tokens,uncertain)
         VALUES ($1,$2,$3,$4,1,$5,1)
         ON CONFLICT (workspace_id,group_id,day_no) DO UPDATE
           SET minute_no=greatest(m.minute_no,$4),
               requests=CASE WHEN m.minute_no<$4 THEN 1 ELSE m.requests+1 END,
               tokens=m.tokens+$5, uncertain=m.uncertain+1
         WHERE (m.minute_no<$4 OR m.requests<$6) AND m.tokens+$5<=$7
         RETURNING requests",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(day)
    .bind(started_ms / 60_000)
    .bind(debit)
    .bind(p.requests_per_minute)
    .bind(i64::from(p.tokens_per_day))
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Limited)?;
    let ticket = Ticket {
        group: a.group_id.clone(),
        subject: a.view_id.to_string(),
        session_id: f.session_id,
        request_id: f.request_id,
        version: p.version,
        policy_rev: f.policy_rev,
        origin: input.origin,
        capture,
        label,
        approval,
        started_ms,
        debit,
        day,
    };
    f.finish(Value::Null).await?;
    Ok(ticket)
}

async fn recheck(f: &mut Flow, ticket: &Ticket) -> Result<(Policy, Capture)> {
    let p = policy(f, false).await?.ok_or(Error::Forbidden)?;
    if ticket.session_id != f.session_id
        || ticket.request_id != f.request_id
        || ticket.policy_rev != f.policy_rev
        || ticket.version != p.version
        || !p.enabled(&ticket.origin)
    {
        return Err(Error::Forbidden);
    }
    let mut capture = ticket.capture.min(p.effective());
    if let Some(id) = ticket.approval {
        let pin = publication(f, Lookup::Pin(id))
            .await?
            .ok_or(Error::Forbidden)?;
        capture = capture.min(Capture::level(pin.capture_max));
    }
    Ok((p, capture))
}

pub async fn checkpoint(mut f: Flow, ticket: &Ticket) -> Result<()> {
    recheck(&mut f, ticket).await?;
    f.finish(Value::Null).await?;
    Ok(())
}

/// A lost/expired permission, timeout or DB failure cannot authorize a
/// fragment. In the absence of a verified settlement the full debit stands.
pub async fn settle(
    mut f: Flow,
    ticket: Ticket,
    outcome: Outcome,
    usage: Option<&Usage>,
) -> Result<()> {
    let (p, capture) = recheck(&mut f, &ticket).await?;
    let a = &f.actor;
    let counts = if let Some(u) = usage {
        if u.input_tokens > 16_777_216 || u.output_tokens > 16_777_216 {
            return Err(Error::Invalid);
        }
        let total = (u.input_tokens + u.output_tokens) as i64;
        sqlx::query(
            "UPDATE model_meter SET tokens=tokens-$4+$5,uncertain=uncertain-1
              WHERE workspace_id=$1 AND group_id=$2 AND day_no=$3 AND uncertain>0
              RETURNING tokens",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(ticket.day)
        .bind(ticket.debit)
        .bind(total)
        .fetch_one(&mut *f.tx)
        .await
        .map_err(db_error)?;
        (Some(u.input_tokens as i32), Some(u.output_tokens as i32))
    } else {
        (None, None)
    };
    if capture >= Capture::Trace {
        let label = ticket.label.filter(|_| capture == Capture::TraceContext);
        // Bound the stored expiry as well as checking live grants on reads.
        // A later renewal must never extend a previously collected record.
        sqlx::query(
            "WITH expired AS (
                 DELETE FROM model_traces WHERE session_id=$6 AND expires_at<=statement_timestamp()
             )
             INSERT INTO model_traces
               (workspace_id,group_id,agent_id,membership_epoch,owner_id,session_id,trace_id,
                grant_version,started_at,elapsed_ms,expires_at,status,prompt_tokens,completion_tokens,
                label,approval_id)
             SELECT $1,$2,$3,$4,$5,$6,$7,$8,to_timestamp($9::bigint/1000.0),
                    greatest(0,floor(extract(epoch FROM clock_timestamp())*1000)::bigint-$9),
                    least(s.expires_at,m.expires_at,r.expires_at,p.expires_at,src.expires_at,
                          clock_timestamp()+make_interval(secs => $10::integer)),
                    $11,$12,$13,$14,CASE WHEN $14::smallint IS NOT NULL THEN $15::uuid END
               FROM current_sessions s
               JOIN model_sessions m USING (session_id)
               JOIN model_routes r USING (workspace_id,group_id)
               LEFT JOIN model_publications p ON p.approval_id=$15
               LEFT JOIN source_runs src ON src.run_id=p.run_id
              WHERE s.session_id=$6 AND ($15 IS NULL OR src.run_id IS NOT NULL)
             RETURNING trace_id",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(&a.owner_id)
        .bind(f.session_id)
        .bind(f.request_id)
        .bind(ticket.version)
        .bind(ticket.started_ms)
        .bind(p.retention_seconds)
        .bind(outcome.name())
        .bind(counts.0)
        .bind(counts.1)
        .bind(label)
        .bind(ticket.approval)
        .fetch_optional(&mut *f.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::Forbidden)?;
    }
    f.finish(Value::Null).await?;
    Ok(())
}
