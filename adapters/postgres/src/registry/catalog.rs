use super::{
    Candidate, Flow, db_error, lock_page, lock_pins, lock_provider, owned, valid_id, visible,
};
use ant_application::{AssetRef, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::types::Json;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Search {
    capability: Option<String>,
    kind: Option<String>,
    role: Option<String>,
    after: Option<Uuid>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Publish {
    role: Option<String>,
    capability: String,
    version: String,
    kind: String,
    description: String,
    #[serde(default = "interactive")]
    mode: String,
    discoverers: Option<Vec<String>>,
    #[serde(default)]
    readers: Vec<String>,
    #[serde(default)]
    callers: Vec<String>,
    input_schema: Value,
    output_schema: Value,
    #[serde(default = "hourly_limit")]
    hourly_limit: i32,
    #[serde(default)]
    replay_safe: bool,
    asset: Option<AssetRef>,
}

fn interactive() -> String {
    "interactive".into()
}

fn hourly_limit() -> i32 {
    60
}

fn kind(s: &str) -> bool {
    matches!(
        s,
        "knowledge" | "skill" | "dataset" | "tool" | "model" | "compute" | "expertise"
    )
}

fn schema(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| {
        (1..=16).contains(&fields.len())
            && fields.iter().all(|(name, ty)| {
                valid_id(name)
                    && matches!(
                        ty.as_str(),
                        Some("string" | "integer" | "number" | "boolean")
                    )
            })
    })
}

impl Publish {
    fn normalize(&mut self, provider: &str) -> Result<()> {
        if !self.role.as_deref().is_none_or(valid_id)
            || !valid_id(&self.capability)
            || !valid_id(&self.version)
            || !kind(&self.kind)
            || !matches!(
                self.mode.as_str(),
                "interactive" | "autonomous" | "delegated"
            )
            || self.description.trim().is_empty()
            || self.description.len() > 2048
            || self.description.contains('\0')
            || !schema(&self.input_schema)
            || !schema(&self.output_schema)
            || !(1..=10000).contains(&self.hourly_limit)
            || self.asset.as_ref().is_some_and(|p| {
                !valid_id(&p.source_id) || !valid_id(&p.asset_id) || !valid_id(&p.version)
            })
        {
            return Err(Error::Invalid);
        }
        for ids in [&mut self.readers, &mut self.callers]
            .into_iter()
            .chain(self.discoverers.iter_mut())
        {
            ids.sort_unstable();
            if ids.len() > 32
                || ids.windows(2).any(|w| w[0] == w[1])
                || ids.iter().any(|id| !valid_id(id) || id == provider)
            {
                return Err(Error::Invalid);
            }
        }
        if let Some(ids) = &self.discoverers
            && self
                .readers
                .iter()
                .chain(&self.callers)
                .any(|id| ids.binary_search(id).is_err())
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}

pub async fn publish(mut f: Flow, mut input: Publish) -> Result<Value> {
    f.require_owner().await?;
    input.normalize(&f.actor.agent_id)?;
    let old = f.reserve("publish_registry", "registry", &input).await?;
    let discoverers = input.discoverers.as_deref().unwrap_or_default();
    let expected = discoverers.len() + input.readers.len() + input.callers.len();
    if let Some(pin) = &input.asset {
        lock_pins(&mut f.tx, &f.actor, &[pin]).await?;
        let audience = [discoverers, &input.readers, &input.callers].concat();
        f.check_assets(std::slice::from_ref(pin), &audience).await?;
    }
    let a = &f.actor;
    if let Some(receipt) = old {
        let id = serde_json::from_value(receipt["service_id"].clone())
            .map_err(|_| Error::Unavailable)?;
        owned(&mut f.tx, a, id).await?;
        // The same names in a later membership must not validate the old consent.
        let live: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM registry_access r JOIN current_bindings b
               ON (b.workspace_id,b.group_id,b.agent_id,b.membership_epoch)
                = (r.workspace_id,r.group_id,r.requester_id,r.requester_epoch)
              WHERE r.workspace_id=$1 AND r.group_id=$2 AND r.service_id=$3
                AND r.initial AND r.status='approved'",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(id)
        .fetch_one(&mut *f.tx)
        .await
        .map_err(db_error)?;
        if live != expected as i64 {
            return Err(Error::NotFound);
        }
        return f.finish(receipt).await;
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO registry_services
            (workspace_id,group_id,agent_id,membership_epoch,role,capability,version,kind,mode,
             description,input_schema,output_schema,hourly_limit,replay_safe,asset,group_discovery)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)
         ON CONFLICT DO NOTHING RETURNING service_id",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&input.role)
    .bind(&input.capability)
    .bind(&input.version)
    .bind(&input.kind)
    .bind(&input.mode)
    .bind(&input.description)
    .bind(&input.input_schema)
    .bind(&input.output_schema)
    .bind(input.hourly_limit)
    .bind(input.replay_safe)
    .bind(input.asset.as_ref().map(Json))
    .bind(input.discoverers.is_none())
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Conflict)?;
    let grants = sqlx::query(
        "INSERT INTO registry_access
            (workspace_id,group_id,service_id,requester_id,requester_epoch,permission,initial,status)
         SELECT b.workspace_id,b.group_id,$3,b.agent_id,b.membership_epoch,g.permission,true,'approved'
           FROM current_bindings b CROSS JOIN LATERAL
             (VALUES ('discover',b.agent_id=ANY($4::text[])),('read',b.agent_id=ANY($5::text[])),
                     ('invoke',b.agent_id=ANY($6::text[]))) g(permission,allowed)
          WHERE b.workspace_id=$1 AND b.group_id=$2 AND g.allowed FOR SHARE OF b",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(id)
    .bind(discoverers).bind(&input.readers).bind(&input.callers)
    .execute(&mut *f.tx).await.map_err(db_error)?;
    if grants.rows_affected() != expected as u64 {
        return Err(Error::NotFound);
    }
    f.finish(json!({"status":"published","service_id":id}))
        .await
}

pub async fn withdraw(mut f: Flow, id: Uuid) -> Result<Value> {
    f.require_owner().await?;
    // Losing a source grant must not prevent its owner from taking the service down.
    let active = lock_provider(&mut f, id).await?;
    let target = format!("registry/{id}");
    if let Some(old) = f.reserve("withdraw_registry", &target, &id).await? {
        return f.finish(old).await;
    }
    if !active {
        return Err(Error::NotFound);
    }
    sqlx::query(
        "UPDATE registry_services SET withdrawn_at=clock_timestamp()
          WHERE workspace_id=$1 AND group_id=$2 AND service_id=$3",
    )
    .bind(&f.actor.workspace_id)
    .bind(&f.actor.group_id)
    .bind(id)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    f.finish(json!({"status":"withdrawn","service_id":id}))
        .await
}

pub async fn directory(mut f: Flow, q: Search) -> Result<Value> {
    if !q.capability.as_deref().is_none_or(valid_id)
        || !q.kind.as_deref().is_none_or(kind)
        || !q.role.as_deref().is_none_or(valid_id)
    {
        return Err(Error::Invalid);
    }
    let a = &f.actor;
    let rows = sqlx::query_as::<_, Candidate>(
        "SELECT s.service_id AS id,s.asset FROM live_registry v
           JOIN registry_services s USING (workspace_id,group_id,service_id)
          WHERE (v.workspace_id,v.group_id,v.viewer_id,v.viewer_epoch)=($1,$2,$3,$4)
            AND ($5::text IS NULL OR v.capability=$5) AND ($6::text IS NULL OR v.kind=$6)
            AND ($7::text IS NULL OR v.role=$7) AND ($8::uuid IS NULL OR v.service_id>$8)
          ORDER BY v.service_id LIMIT 51 FOR SHARE OF s",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(q.capability)
    .bind(q.kind)
    .bind(q.role)
    .bind(q.after)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    let ids = lock_page(&mut f.tx, a, &rows).await?;
    let mut services: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'service_id',service_id,'agent_id',agent_id,'role',role,'capability',capability,
            'kind',kind,'version',version,'mode',mode,'online',online,
            'accepting',online AND accepting,'load',CASE WHEN online THEN load ELSE 0 END,
            'can_read',can_read,'can_invoke',can_invoke)
           FROM live_registry
          WHERE (workspace_id,group_id,viewer_id,viewer_epoch)=($1,$2,$3,$4)
            AND service_id=ANY($5) ORDER BY service_id",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&ids)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    let next = (services.len() > 50).then(|| services[49]["service_id"].clone());
    services.truncate(50);
    f.finish(json!({"services":services,"next_cursor":next}))
        .await
}

pub async fn details(mut f: Flow, id: Uuid) -> Result<Value> {
    let s = visible(&mut f.tx, &f.actor, id).await?;
    if !s.can_read {
        return Err(Error::NotFound);
    }
    f.finish(json!({
        "service_id":s.service_id,"agent_id":s.agent_id,"role":s.role,
        "capability":s.capability,"version":s.version,"kind":s.kind,"mode":s.mode,
        "description":s.description,"input_schema":s.input_schema,"output_schema":s.output_schema,
        "replay_safe":s.replay_safe,"hourly_limit":s.hourly_limit,"asset":s.asset,
        "online":s.online,"accepting":s.online && s.accepting,"load":if s.online {s.load} else {0},
        "can_read":s.can_read,"can_invoke":s.can_invoke
    }))
    .await
}
