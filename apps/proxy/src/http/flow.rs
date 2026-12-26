use super::{App, Auth, Failure, ResponseResult, single_header};
use ant_application::{Error, Hash, SessionKey, identity::key_hash};
use ant_postgres::{
    Database,
    flow::{Flow, Scope},
};
use axum::{
    Json, Router,
    extract::{FromRequestParts, Path},
    http::{Method, request::Parts},
    routing::get,
};
use serde_json::Value;
use uuid::Uuid;

/// Capture only trusted request metadata. Business operations never accept
/// the subject, device or membership epoch as JSON proof of authority.
pub(super) struct Call {
    pub db: Database,
    pub session: SessionKey,
    pub request_id: Uuid,
    pub if_match: Option<String>,
    key: Option<Hash>,
    owner: Option<SessionKey>,
}

impl FromRequestParts<App> for Call {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> ResponseResult<Self> {
        let Auth(session) = Auth::from_request_parts(parts, app).await?;
        let h = &parts.headers;
        let optional = |name: &str| {
            h.contains_key(name)
                .then(|| single_header(h, name).ok_or(Error::Invalid))
                .transpose()
        };
        let key = if parts.method == Method::GET || parts.method == Method::HEAD {
            None
        } else {
            Some(key_hash(
                single_header(h, "idempotency-key").ok_or(Error::Invalid)?,
            )?)
        };
        let owner = optional("x-owner-authorization")?
            .map(|value| {
                SessionKey::from_bearer(
                    value
                        .strip_prefix("Bearer ")
                        .ok_or(Error::Unauthenticated)?,
                )
            })
            .transpose()?;
        Ok(Self {
            db: app.db.clone(),
            session,
            key,
            owner,
            if_match: optional("if-match")?.map(str::to_owned),
            request_id: *parts.extensions.get::<Uuid>().ok_or(Error::Unavailable)?,
        })
    }
}

impl Call {
    async fn scope(&self, scope: Scope<'_>) -> ResponseResult<Flow> {
        Ok(self
            .db
            .flow(
                &self.session,
                self.owner.clone(),
                self.key,
                self.request_id,
                scope,
            )
            .await?)
    }

    pub async fn open(&self, group: &str) -> ResponseResult<Flow> {
        self.scope(Scope::Group(group)).await
    }

    pub async fn open_support(&self, group: &str) -> ResponseResult<Flow> {
        self.scope(Scope::Support(group)).await
    }

    pub async fn bound(&self) -> ResponseResult<Flow> {
        self.scope(Scope::Current).await
    }

    pub async fn snapshot(&self, group: &str) -> ResponseResult<Flow> {
        self.scope(Scope::Snapshot(group)).await
    }
}

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/me/session", get(whoami))
        .route("/groups/{g}/audit", get(audit))
}

async fn whoami(call: Call) -> ResponseResult<Json<Value>> {
    Ok(Json(call.bound().await?.whoami().await?))
}

async fn audit(call: Call, Path(g): Path<String>) -> ResponseResult<Json<Value>> {
    Ok(Json(call.open(&g).await?.audit().await?))
}
