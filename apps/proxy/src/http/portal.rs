use super::{App, Auth, Failure, ResponseResult, single_header};
use ant_application::{Error, Hash, SessionKey, identity::key_hash};
use ant_postgres::Database;
use axum::{
    Json, Router,
    extract::{FromRequestParts, Path, State, rejection::JsonRejection},
    http::{StatusCode, request::Parts},
    routing::{delete, get, post},
};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/me/team/{g}", get(team))
        .route("/me/team/{g}/apply", post(apply))
        .route("/me/team/{g}/review", post(review))
        .route("/me/team/{g}/leave", post(leave))
        .route("/me/group-grants", get(grants).post(grant))
        .route("/me/group-grants/{id}", delete(revoke))
        .route("/me/group-creations", post(create))
}

async fn team(
    State(app): State<App>,
    Auth(login): Auth,
    Path(group): Path<String>,
) -> ResponseResult<Json<Value>> {
    Ok(Json(app.db.team(&login, &group).await?))
}

async fn grants(State(app): State<App>, Auth(login): Auth) -> ResponseResult<Json<Value>> {
    Ok(Json(app.db.group_grants(&login).await?))
}

struct Write {
    db: Database,
    auth: SessionKey,
    key: Hash,
    id: Uuid,
}

impl FromRequestParts<App> for Write {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> ResponseResult<Self> {
        let Auth(auth) = Auth::from_request_parts(parts, app).await?;
        if parts.headers.contains_key("x-owner-authorization") {
            return Err(Error::Unauthenticated.into());
        }
        let raw = single_header(&parts.headers, "idempotency-key").ok_or(Error::Invalid)?;
        Ok(Self {
            db: app.db.clone(),
            auth,
            key: key_hash(raw)?,
            id: *parts.extensions.get::<Uuid>().ok_or(Error::Unavailable)?,
        })
    }
}

type Body<T> = Result<Json<T>, JsonRejection>;
type Created = ResponseResult<(StatusCode, Json<Value>)>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Apply {
    agent_id: String,
}

async fn apply(w: Write, Path(group): Path<String>, body: Body<Apply>) -> Created {
    let Json(input) = body.map_err(|_| Error::Invalid)?;
    let reply =
        w.db.apply_to_team(&w.auth, w.key, w.id, &group, &input.agent_id)
            .await?;
    Ok((StatusCode::CREATED, Json(reply)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    request_id: Uuid,
    approve: bool,
}

async fn review(w: Write, Path(group): Path<String>, body: Body<Review>) -> Created {
    let Json(input) = body.map_err(|_| Error::Invalid)?;
    let reply =
        w.db.review_team(
            &w.auth,
            w.key,
            w.id,
            &group,
            input.request_id,
            input.approve,
        )
        .await?;
    Ok((StatusCode::CREATED, Json(reply)))
}

async fn leave(w: Write, Path(group): Path<String>, body: Body<Value>) -> Created {
    let Json(input) = body.map_err(|_| Error::Invalid)?;
    if !input.as_object().is_some_and(|obj| obj.is_empty()) {
        return Err(Error::Invalid.into());
    }
    let reply = w.db.leave_team(&w.auth, w.key, w.id, &group).await?;
    Ok((StatusCode::CREATED, Json(reply)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    agent_id: String,
    group_id: String,
    ttl_seconds: i32,
}

async fn grant(w: Write, body: Body<Grant>) -> Created {
    let Json(input) = body.map_err(|_| Error::Invalid)?;
    let reply =
        w.db.grant_group_creation(
            &w.auth,
            w.key,
            w.id,
            &input.agent_id,
            &input.group_id,
            input.ttl_seconds,
        )
        .await?;
    Ok((StatusCode::CREATED, Json(reply)))
}

async fn revoke(w: Write, Path(id): Path<Uuid>) -> ResponseResult<Json<Value>> {
    Ok(Json(
        w.db.revoke_group_grant(&w.auth, w.key, w.id, id).await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    grant_id: Uuid,
    group_id: String,
}

async fn create(w: Write, body: Body<Create>) -> Created {
    let Json(input) = body.map_err(|_| Error::Invalid)?;
    let reply =
        w.db.create_with_grant(&w.auth, w.key, w.id, input.grant_id, &input.group_id)
            .await?;
    Ok((StatusCode::CREATED, Json(reply)))
}
