//! RFC 7662, using the pinned IdP's access-token profile. The access token
//! itself is opaque: no local parsing of unsigned assertions or JWT payloads.
use crate::federation::{LoginMode, Policy};
use ant_application::{Error, Result, SessionKey, identity::Credential};
use ant_postgres::Database;
use reqwest::{StatusCode, header};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Semaphore;

const MAX_REPLY: usize = 16 * 1024;
static SLOTS: Semaphore = Semaphore::const_new(2);

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
struct Claims {
    active: bool,
    iss: String,
    sub: String,
    aud: Audience,
    exp: i64,
    nbf: Option<i64>,
    iat: Option<i64>,
    client_id: String,
    scope: String,
    token_type: String,
    token_use: Option<String>,
    cnf: Option<serde::de::IgnoredAny>,
}

impl Claims {
    fn validate(self, policy: &Policy, now: i64) -> Result<Credential> {
        let audience = match &self.aud {
            Audience::One(a) => a == &policy.audience,
            Audience::Many(a) => a.contains(&policy.audience),
        };
        if !self.active
            || self.iss != policy.issuer
            || !audience
            || self.client_id != policy.client_id
            || !self.scope.split(' ').any(|s| s == policy.required_scope)
            || !self.token_type.eq_ignore_ascii_case("bearer")
            || self
                .token_use
                .as_deref()
                .is_some_and(|s| !matches!(s, "access" | "access_token"))
            || self.cnf.is_some()
            || !(1..=255).contains(&self.sub.len())
            || !self.sub.bytes().all(|b| b.is_ascii_graphic())
            || self.exp <= now
            || self.nbf.is_some_and(|t| t > now)
            || self.iat.is_some_and(|t| t > now)
        {
            return Err(Error::Unauthenticated);
        }
        Ok(Credential::Introspected {
            issuer: self.iss,
            subject_hash: Sha256::digest(self.sub.as_bytes()).into(),
            expires_at: self.exp.min(now.saturating_add(policy.max_login_seconds)),
        })
    }
}

pub(super) async fn verify(mode: &LoginMode, db: &Database, token: &str) -> Result<Credential> {
    // Workload grants are service-only, including unknown, malformed or
    // expired ones. Never ask the external IdP what they mean.
    if token.starts_with("aart_") {
        return Err(Error::Unauthenticated);
    }
    let issuer = match mode {
        LoginMode::Lab => return SessionKey::from_bearer(token).map(Credential::Local),
        LoginMode::Intranet(_) => return Err(Error::Unauthenticated),
        LoginMode::Enterprise(issuer) => issuer,
    };
    let unpadded = token.trim_end_matches('=');
    if !(32..=4096).contains(&token.len())
        || unpadded.is_empty()
        || !unpadded
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~+/".contains(&b))
    {
        return Err(Error::Unauthenticated);
    }
    let _slot = SLOTS.try_acquire().map_err(|_| Error::Limited)?;
    if let Ok(key) = SessionKey::from_bearer(token)
        && db.is_local_credential(&key).await?
    {
        return Err(Error::Unauthenticated);
    }
    let mut response = issuer
        .introspect(token)
        .send()
        .await
        .map_err(|_| Error::Unavailable)?;
    let json = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"));
    if response.status() != StatusCode::OK
        || !json
        || response
            .content_length()
            .is_some_and(|len| len > MAX_REPLY as u64)
    {
        return Err(Error::Unavailable);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Unavailable)? {
        if chunk.len() > MAX_REPLY - bytes.len() {
            return Err(Error::Unavailable);
        }
        bytes.extend_from_slice(&chunk);
    }
    // A standard inactive response has only {"active":false}. Missing,
    // malformed or duplicate required claims are equally non-authoritative.
    let claims: Claims = serde_json::from_slice(&bytes).map_err(|_| Error::Unauthenticated)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Unavailable)?
        .as_secs();
    claims.validate(
        &issuer.policy,
        now.try_into().map_err(|_| Error::Unavailable)?,
    )
}
