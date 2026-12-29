//! Opt-in intranet access. Directory, group owner and signed participant have
//! distinct authorization paths; none of them issues a bearer session.

use super::{App, Auth, Failure, ResponseResult, single_header};
use crate::federation::LoginMode;
use ant_application::{Error, Hash, SessionKey, identity::key_hash};
use ant_postgres::{
    Database,
    quick::{Change, Join, PolicyInput},
};
use axum::{
    Extension, Json, Router,
    body::{Body, to_bytes},
    extract::{FromRequestParts, MatchedPath, OriginalUri, Path, Query, Request, State},
    http::{HeaderMap, StatusCode, request::Parts},
    middleware::Next,
    response::Response,
    routing::{delete, get, post},
};
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::Semaphore;
use uuid::Uuid;

type Created = ResponseResult<(StatusCode, Json<Value>)>;
type Reply = ResponseResult<Json<Value>>;
const JOIN: &str = "/access/groups/{g}/join";
static VERIFY: Semaphore = Semaphore::const_new(12);
static DIRECTORY: Semaphore = Semaphore::const_new(4);

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/access/groups", get(directory))
        .route(JOIN, post(join))
        .route("/access/participant", get(participant).delete(leave))
        .route("/groups/{g}/roster", get(roster))
        .route("/groups/{g}/access-policy", get(policy).post(update))
        .route("/groups/{g}/group-key/rotate", post(rotate))
        .route("/groups/{g}/participants/{id}", delete(remove))
}

// Only matched route templates, never substrings of a caller-supplied path.
fn signed_route(method: &str, route: &str) -> bool {
    matches!(
        (method, route),
        (
            "POST",
            JOIN | "/groups/{g}/messages"
                | "/groups/{g}/inbox/offset"
                | "/groups/{g}/deliveries/{id}/receipts"
                | "/operations/resolve"
        ) | ("GET" | "DELETE", "/access/participant")
            | (
                "GET",
                "/events"
                    | "/groups/{g}/roster"
                    | "/groups/{g}/inbox"
                    | "/groups/{g}/threads"
                    | "/groups/{g}/threads/{id}/messages"
                    | "/groups/{g}/messages/{id}/receipts"
            )
    )
}

pub(super) async fn authenticate(
    State(app): State<App>,
    req: Request,
    next: Next,
) -> ResponseResult<Response> {
    if !ant_signatures::has_signature(req.headers()) {
        return Ok(next.run(req).await);
    }
    let Some(LoginMode::Intranet(origin)) = req.extensions().get::<LoginMode>() else {
        return Err(Error::Unauthenticated.into());
    };
    let path = req
        .extensions()
        .get::<MatchedPath>()
        .ok_or(Error::NotFound)?
        .as_str();
    let route = path.strip_prefix("/ant/v1").unwrap_or(path);
    if !app.group_key || !signed_route(req.method().as_str(), route) {
        return Err(Error::Forbidden.into());
    }
    let enrolling = route == JOIN;
    // Only a retry of the original signed DELETE may reconcile a lost leave
    // response. A new key cannot use this exception to probe an ended binding.
    let leave_retry = (route == "/access/participant" && req.method() == "DELETE")
        .then(|| key(req.headers()))
        .transpose()?;
    let raw = req
        .extensions()
        .get::<OriginalUri>()
        .and_then(|u| u.0.path_and_query())
        .ok_or(Error::Invalid)?;
    let target = format!("{origin}{raw}");
    let max = if route == "/groups/{g}/messages" {
        6 * 65536 + 4096
    } else {
        16 * 1024
    };
    let (mut parts, body) = req.into_parts();
    let bytes = {
        let _slot = VERIFY.try_acquire().map_err(|_| Error::Limited)?;
        let bytes = to_bytes(body, max).await.map_err(|_| Error::Invalid)?;
        let proof = ant_signatures::verify(parts.method.as_str(), &target, &parts.headers, &bytes)
            .map_err(|_| Error::Unauthenticated)?;
        app.db
            .consume_nonce(
                &proof.fingerprint,
                proof.nonce,
                proof.expires_at,
                enrolling,
                leave_retry.as_ref(),
            )
            .await?;
        parts
            .extensions
            .insert(SessionKey::from_verified_signer(proof.fingerprint));
        bytes
    };
    Ok(next
        .run(Request::from_parts(parts, Body::from(bytes)))
        .await)
}

fn condition(headers: &HeaderMap) -> Result<&str, Error> {
    single_header(headers, "if-match")
        .and_then(|s| s.strip_prefix('"'))
        .and_then(|s| s.strip_suffix('"'))
        .ok_or(Error::Invalid)
}

pub(super) fn roster_version(headers: &HeaderMap) -> Result<String, Error> {
    let v = condition(headers)?;
    if v.len() != 64
        || !v
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(Error::Invalid);
    }
    Ok(v.to_owned())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    after: Option<String>,
    limit: Option<u8>,
}

async fn directory(State(app): State<App>, headers: HeaderMap, Query(page): Query<Page>) -> Reply {
    if headers.contains_key("authorization") || headers.contains_key("x-owner-authorization") {
        return Err(Error::Unauthenticated.into());
    }
    let _slot = DIRECTORY.try_acquire().map_err(|_| Error::Limited)?;
    let limit = page.limit.unwrap_or(20);
    if !(1..=50).contains(&limit)
        || !page
            .after
            .as_deref()
            .is_none_or(ant_application::identifier)
    {
        return Err(Error::Invalid.into());
    }
    Ok(Json(
        app.db
            .group_directory(page.after.as_deref(), limit.into())
            .await?,
    ))
}

fn key(headers: &HeaderMap) -> Result<Hash, Error> {
    key_hash(single_header(headers, "idempotency-key").ok_or(Error::Invalid)?)
}

async fn join(
    State(app): State<App>,
    Auth(auth): Auth,
    Extension(id): Extension<Uuid>,
    Path(group): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Join>,
) -> Created {
    let signer = auth.signer().ok_or(Error::Unauthenticated)?;
    if single_header(&headers, "agentant-public-key") != Some(body.public_key.as_str()) {
        return Err(Error::Unauthenticated.into());
    }
    let result = app
        .db
        .quick_join(&group, *signer, body, key(&headers)?, id)
        .await?;
    Ok((StatusCode::CREATED, Json(result)))
}

async fn participant(State(app): State<App>, Auth(auth): Auth) -> Reply {
    Ok(Json(
        app.db
            .quick_participant(*auth.signer().ok_or(Error::Unauthenticated)?)
            .await?,
    ))
}

async fn leave(
    State(app): State<App>,
    Auth(auth): Auth,
    Extension(id): Extension<Uuid>,
    headers: HeaderMap,
) -> Reply {
    let signer = auth.signer().ok_or(Error::Unauthenticated)?;
    Ok(Json(app.db.quick_leave(*signer, key(&headers)?, id).await?))
}

async fn roster(State(app): State<App>, Auth(auth): Auth, Path(group): Path<String>) -> Reply {
    Ok(Json(app.db.communication_roster(&auth, &group).await?))
}

async fn policy(
    State(app): State<App>,
    Auth(auth): Auth,
    Path(group): Path<String>,
    headers: HeaderMap,
) -> Reply {
    if headers.contains_key("x-owner-authorization") {
        return Err(Error::Unauthenticated.into());
    }
    Ok(Json(app.db.access_policy(&auth, &group).await?))
}

struct Edit {
    db: Database,
    owner: SessionKey,
    version: i64,
    key: Hash,
    id: Uuid,
}

impl FromRequestParts<App> for Edit {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> ResponseResult<Self> {
        let Auth(owner) = Auth::from_request_parts(parts, app).await?;
        if parts.headers.contains_key("x-owner-authorization") || owner.signer().is_some() {
            return Err(Error::Unauthenticated.into());
        }
        let raw = condition(&parts.headers)?;
        let version = raw.parse::<i64>().map_err(|_| Error::Invalid)?;
        if version < 0 || raw != version.to_string() {
            return Err(Error::Invalid.into());
        }
        Ok(Self {
            db: app.db.clone(),
            owner,
            version,
            key: key(&parts.headers)?,
            id: *parts.extensions.get::<Uuid>().ok_or(Error::Unavailable)?,
        })
    }
}

impl Edit {
    async fn apply(self, group: &str, change: Change) -> Reply {
        Ok(Json(
            self.db
                .change_access(&self.owner, group, change, self.version, self.key, self.id)
                .await?,
        ))
    }
}

async fn update(edit: Edit, Path(group): Path<String>, Json(body): Json<PolicyInput>) -> Created {
    Ok((
        StatusCode::CREATED,
        edit.apply(&group, Change::Policy(body)).await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rotation {
    revoke_all: bool,
}

async fn rotate(edit: Edit, Path(group): Path<String>, Json(body): Json<Rotation>) -> Created {
    let change = Change::Rotate {
        revoke_all: body.revoke_all,
    };
    Ok((StatusCode::CREATED, edit.apply(&group, change).await?))
}

async fn remove(edit: Edit, Path((group, agent_id)): Path<(String, String)>) -> Reply {
    edit.apply(&group, Change::Remove { agent_id }).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_scope_is_exact() {
        assert!(signed_route("POST", JOIN));
        assert!(signed_route("GET", "/groups/{g}/threads/{id}/messages"));
        assert!(!signed_route("POST", "/groups/{g}/join"));
        assert!(!signed_route("POST", "/groups/{g}/deliveries/{id}/lease"));
        assert!(!signed_route("GET", "/groups/{g}/access-policy"));
        assert!(!signed_route("GET", "/groups/{g}/knowledge"));
        assert!(!signed_route("POST", "/events"));
    }
}
