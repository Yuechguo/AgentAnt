//! A separate site credential and listener. Never redirect, inherit a proxy,
//! interpret a URL supplied by the peer, or forward an error response.

use std::{
    collections::BTreeSet,
    env,
    net::SocketAddr,
    time::{Duration, Instant},
};

use ant_ports::Error;
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{
    Client, Method, Response, StatusCode,
    header::{AUTHORIZATION, HeaderValue},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;

use crate::{
    Failure::{self, Ingest},
    Result,
    local::{Input, Item, MAX_BYTES, MAX_ITEMS, Purpose, Snapshot, Source, manifest_digest},
};

const PROTOCOL: Failure = Ingest("invalid_ingest_response");
const CONFIG: Failure = Ingest("invalid_site_configuration");

fn id(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && !matches!(value, "." | "..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
}

fn endpoint(raw: &str) -> Result<Url> {
    let raw = raw.strip_suffix('/').unwrap_or(raw);
    let raw = raw.strip_suffix("/ingest/v1").unwrap_or(raw);
    let address: SocketAddr = raw
        .strip_prefix("http://")
        .ok_or(CONFIG)?
        .parse()
        .map_err(|_| CONFIG)?;
    if !address.ip().is_loopback() || address.port() == 0 {
        return Err(CONFIG);
    }
    Url::parse(&format!("http://{address}/ingest/v1/")).map_err(|_| CONFIG)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Limits {
    api_version: String,
    max_batch_bytes: usize,
    max_items: usize,
    site_id: Option<String>,
    source_id: Option<String>,
}

impl Limits {
    fn check(&self, selected: &[Item]) -> Result<()> {
        if selected.len() > self.max_items.min(MAX_ITEMS)
            || selected.iter().any(|item| {
                !id(&item.asset_id)
                    || !(1..=self.max_batch_bytes.min(MAX_BYTES)).contains(&item.size_bytes)
            })
            || selected.iter().map(|item| item.size_bytes).sum::<usize>() > 8 * 1024 * 1024
        {
            return Err(Error::LimitExceeded.into());
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    batch_no: usize,
    digest: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    lease_epoch: u64,
    expires_at: String,
    binding_id: String,
    site_id: String,
    source_id: String,
    group_id: String,
    mode: String,
    preview_id: Option<String>,
    run_id: Option<String>,
    policy_rev: Option<u64>,
    source_revision: Option<String>,
    manifest_digest: Option<String>,
    selected: Option<Vec<Item>>,
    received: Option<Vec<Receipt>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    state: String,
    received: Vec<Receipt>,
    missing: Vec<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Renewal {
    lease_epoch: u64,
    expires_at: String,
}

struct Site {
    client: Client,
    base: Url,
    bearer: HeaderValue,
}

impl Site {
    fn from_env() -> Result<Self> {
        let base = endpoint(&env::var("ANTCOLONY_INGEST_URL").map_err(|_| CONFIG)?)?;
        let token = env::var("ANTCOLONY_SITE_TOKEN").map_err(|_| CONFIG)?;
        if !(32..=256).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(CONFIG);
        }
        let mut bearer = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| CONFIG)?;
        bearer.set_sensitive(true);
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| CONFIG)?;
        Ok(Self {
            client,
            base,
            bearer,
        })
    }

    async fn request(
        &self,
        method: Method,
        segments: &[&str],
        body: Option<Value>,
    ) -> Result<Response> {
        if !segments.iter().all(|s| id(s)) {
            return Err(PROTOCOL);
        }
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|_| CONFIG)?
            .pop_if_empty()
            .extend(segments);
        let post = method == Method::POST;
        let mut request = self
            .client
            .request(method, url)
            .header(AUTHORIZATION, &self.bearer);
        if post {
            request = request.header("Idempotency-Key", Uuid::new_v4().to_string());
        }
        if let Some(value) = body {
            request = request.json(&value);
        }
        let response = request.send().await.map_err(|_| {
            Ingest(if post {
                "outcome_unknown"
            } else {
                "ingest_unavailable"
            })
        })?;
        if !response.status().is_success() {
            return Err(Ingest("ingest_rejected"));
        }
        Ok(response)
    }

    async fn post(&self, segments: &[&str], body: Value, expected: StatusCode) -> Result<()> {
        let mut response = self.request(Method::POST, segments, Some(body)).await?;
        if response.status() != expected || response.chunk().await.map_err(|_| PROTOCOL)?.is_some()
        {
            return Err(PROTOCOL);
        }
        Ok(())
    }

    async fn limits(&self, input: &Input) -> Result<Limits> {
        let caps = self.request(Method::GET, &["capabilities"], None).await?;
        let limits: Limits = decode(caps).await?;
        if limits.api_version != "1" || limits.max_items == 0 || limits.max_batch_bytes == 0 {
            return Err(Ingest("incompatible_ingest"));
        }
        if limits
            .source_id
            .as_deref()
            .is_some_and(|s| s != input.source.id())
        {
            return Err(Ingest("site_scope_mismatch"));
        }
        Ok(limits)
    }

    async fn claim(&self, input: &Input, queue: &str) -> Result<Option<(Limits, Claim)>> {
        let limits = self.limits(input).await?;
        let res = self.request(Method::POST, &[queue, "claim"], None).await?;
        if res.status() == StatusCode::NO_CONTENT {
            return Ok(None);
        }
        let grant: Claim = decode(res).await?;
        if !id(&grant.site_id)
            || !id(&grant.binding_id)
            || grant.lease_epoch == 0
            || grant.expires_at.is_empty()
            || grant.group_id != input.source.group()
            || grant.source_id != input.source.id()
            || grant.mode != input.source.mode()
            || limits.site_id.as_ref().is_some_and(|s| *s != grant.site_id)
        {
            return Err(Ingest("site_scope_mismatch"));
        }
        Ok(Some((limits, grant)))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tracked {
    binding_id: Uuid,
    group_id: String,
    source_id: String,
    base_revision: String,
    asset_ids: Vec<String>,
    pending: Option<Pending>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    preview_id: Uuid,
    manifest_digest: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposed {
    preview_id: Uuid,
}

pub async fn reconcile(input: &Input, event: Option<&str>) -> Result<Value> {
    if !matches!(input.source, Source::GitMethods) {
        return Err(Error::Denied.into());
    }
    let site = Site::from_env()?;
    let limits = site.limits(input).await?;
    let base: Tracked = decode(site.request(Method::GET, &["tracked"], None).await?).await?;
    if base.group_id != input.source.group() || base.source_id != input.source.id() {
        return Err(Ingest("site_scope_mismatch"));
    }
    let snapshot = Snapshot::open(
        input,
        Purpose::Follow {
            since: &base.base_revision,
            event,
            ids: &base.asset_ids,
        },
    )?;
    let m = snapshot.manifest()?;
    limits.check(&m.selected)?;
    snapshot.check_current()?;
    if base.base_revision == m.source_revision {
        return Ok(json!({"state":"unchanged","source_revision":m.source_revision}));
    }
    let preview = match base.pending {
        Some(p) if p.manifest_digest == m.manifest_digest => p.preview_id,
        _ => {
            let body = json!({"binding_id":base.binding_id,"base_revision":base.base_revision,
                "source_revision":m.source_revision,"manifest_digest":m.manifest_digest,"selected":m.selected});
            let result: Proposed =
                decode(site.request(Method::POST, &["changes"], Some(body)).await?).await?;
            result.preview_id
        }
    };
    Ok(
        json!({"state":"pending_review","preview_id":preview,"source_revision":m.source_revision,
        "manifest_digest":m.manifest_digest,"count":m.selected.len()}),
    )
}

async fn decode<T: DeserializeOwned>(mut response: Response) -> Result<T> {
    if response.status() != StatusCode::OK {
        return Err(PROTOCOL);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| PROTOCOL)? {
        if bytes.len() + chunk.len() > 128 * 1024 {
            return Err(PROTOCOL);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| PROTOCOL)
}

pub async fn preview(input: &Input) -> Result<Value> {
    let site = Site::from_env()?;
    let Some((limits, grant)) = site.claim(input, "previews").await? else {
        return Ok(json!({"state": "idle"}));
    };
    let Claim {
        preview_id: Some(preview),
        run_id: None,
        selected: None,
        received: None,
        manifest_digest: None,
        source_revision: None,
        policy_rev: None,
        lease_epoch,
        ..
    } = grant
    else {
        return Err(PROTOCOL);
    };
    if !id(&preview) {
        return Err(PROTOCOL);
    }
    let selection = Snapshot::open(input, Purpose::Preview)?;
    let m = selection.manifest()?;
    limits.check(&m.selected)?;
    selection.check_current()?;
    site.post(
        &["previews", &preview, "manifest"],
        json!({"lease_epoch": lease_epoch, "source_revision": m.source_revision,
               "manifest_digest": m.manifest_digest, "selected": m.selected}),
        StatusCode::NO_CONTENT,
    )
    .await?;
    Ok(
        json!({"state": "ready", "preview_id": preview, "source_revision": m.source_revision,
              "manifest_digest": m.manifest_digest, "count": m.selected.len()}),
    )
}

fn received_numbers(selected: &[Item], receipts: &[Receipt]) -> Result<BTreeSet<usize>> {
    let mut numbers = BTreeSet::new();
    for receipt in receipts {
        if selected
            .get(receipt.batch_no)
            .is_none_or(|item| item.digest != receipt.digest)
            || !numbers.insert(receipt.batch_no)
        {
            return Err(PROTOCOL);
        }
    }
    Ok(numbers)
}

struct Run<'a> {
    site: &'a Site,
    id: String,
    epoch: u64,
    last_renewal: Instant,
}

impl Run<'_> {
    async fn renew_if_due(&mut self) -> Result<()> {
        // The server clock decides validity. Never try to extend an old epoch.
        if self.last_renewal.elapsed() >= Duration::from_secs(8) {
            let body = json!({"lease_epoch": self.epoch});
            let response = self
                .site
                .request(Method::POST, &["runs", &self.id, "renew"], Some(body))
                .await?;
            let renewed: Renewal = decode(response).await?;
            if renewed.lease_epoch != self.epoch || renewed.expires_at.is_empty() {
                return Err(PROTOCOL);
            }
            self.last_renewal = Instant::now();
        }
        Ok(())
    }

    async fn stage(
        &mut self,
        input: &Input,
        revision: &str,
        digest: &str,
        selected: &[Item],
        received: &[Receipt],
    ) -> Result<Value> {
        if manifest_digest(revision, selected)? != digest {
            return Err(Error::Integrity.into());
        }
        let done = received_numbers(selected, received)?;
        let missing: BTreeSet<_> = (0..selected.len()).filter(|i| !done.contains(i)).collect();
        if !done.is_empty() {
            let response = self
                .site
                .request(Method::GET, &["runs", &self.id], None)
                .await?;
            let ledger: Ledger = decode(response).await?;
            if ledger.state != "uploading"
                || received_numbers(selected, &ledger.received)? != done
                || ledger.missing.len() != missing.len()
                || ledger.missing.into_iter().collect::<BTreeSet<_>>() != missing
            {
                return Err(PROTOCOL);
            }
        }
        // Recompute the complete local selection before sending the first
        // byte. Server locators never become filesystem or subprocess input.
        let source = Snapshot::open(input, Purpose::Upload { revision, selected })?;
        let local = source.manifest()?;
        if local.selected != selected || local.manifest_digest != digest {
            return Err(Error::Integrity.into());
        }
        for &batch_no in &missing {
            self.renew_if_due().await?;
            let item = &selected[batch_no];
            let text = source.read(item)?;
            source.check_current()?;
            let body = json!({
                "lease_epoch": self.epoch, "batch_no": batch_no,
                "digest": item.digest, "content": STANDARD.encode(text.as_bytes())
            });
            let res = self
                .site
                .request(Method::POST, &["runs", &self.id, "batches"], Some(body))
                .await?;
            let receipt: Receipt = decode(res).await?;
            if receipt.batch_no != batch_no || receipt.digest != item.digest {
                return Err(PROTOCOL);
            }
        }
        self.renew_if_due().await?;
        source.check_current()?;
        self.site.post(
            &["runs", &self.id, "complete"],
            json!({"lease_epoch": self.epoch, "manifest_digest": digest, "batch_count": selected.len()}),
            StatusCode::ACCEPTED,
        ).await?;
        Ok(
            json!({"state": "staged", "run_id": self.id, "batch_count": selected.len(),
                  "uploaded": missing.len(), "resumed": done.len()}),
        )
    }
}

pub async fn upload(input: &Input) -> Result<Value> {
    let site = Site::from_env()?;
    let Some((limits, grant)) = site.claim(input, "runs").await? else {
        return Ok(json!({"state": "idle"}));
    };
    let Claim {
        run_id: Some(run_id),
        preview_id: None,
        selected: Some(selected),
        received: Some(received),
        source_revision: Some(revision),
        manifest_digest: Some(digest),
        lease_epoch,
        policy_rev: Some(1..),
        ..
    } = grant
    else {
        return Err(PROTOCOL);
    };
    if !id(&run_id) || !id(&revision) {
        return Err(PROTOCOL);
    }
    limits.check(&selected)?;
    let mut run = Run {
        site: &site,
        id: run_id,
        epoch: lease_epoch,
        last_renewal: Instant::now(),
    };
    let result = run
        .stage(input, &revision, &digest, &selected, &received)
        .await;
    // Do not mark an ambiguous HTTP outcome as a failed import. A later
    // claimant reconciles the database ledger rather than relying on local state.
    if let Err(error @ Failure::Local(_)) = &result {
        site.post(
            &["runs", &run.id, "fail"],
            json!({"lease_epoch": lease_epoch, "category": error.code()}),
            StatusCode::NO_CONTENT,
        )
        .await?;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_literal_loopback_origins_and_fixed_ingest_prefixes() {
        for allowed in [
            "http://127.0.0.1:3241",
            "http://127.0.0.1:3241/ingest/v1/",
            "http://[::1]:3241",
        ] {
            assert!(endpoint(allowed).is_ok());
        }
        for denied in [
            "https://127.0.0.1:3241",
            "http://localhost:3241",
            "http://192.0.2.1:3241",
            "http://[::]:3241",
            "http://127.0.0.1:0",
            "http://user@127.0.0.1:3241",
            "http://127.0.0.1:3241#fragment",
            "http://127.0.0.1:3241/ant/v1",
            "http://127.0.0.1:3241/secret/../ingest/v1",
        ] {
            assert!(endpoint(denied).is_err());
        }
        for bad_segment in ["", ".", "..", "/absolute", "%2e", "a/b", "a\\b"] {
            assert!(!id(bad_segment));
        }
    }
}
