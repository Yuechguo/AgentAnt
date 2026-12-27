//! Self-service has a separate entry surface. Neither an Owner password nor
//! a device code is accepted by the normal bearer extractor.
use super::{App, Auth, Failure, ResponseResult, single_header};
use crate::federation::LoginMode;
use ant_application::{
    Error, Hash,
    identity::{Outcome, key_hash},
};
use ant_postgres::access::{Decision, Device, DeviceReview, ListenerRule, Poll, SignIn, Ticket};
use axum::{
    Extension, Json, Router,
    extract::{FromRequestParts, Path, State, rejection::JsonRejection},
    http::{StatusCode, header, request::Parts},
    routing::{delete, get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use uuid::Uuid;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/access/register", post(sign_in::<true>))
        .route("/access/login", post(sign_in::<false>))
        .route("/access/devices", post(start))
        .route("/access/poll", post(poll))
        .route("/access/review", post(review))
        .route("/access/decide", post(decide))
        .route("/access/disconnect", post(disconnect))
        .route("/me/devices", get(devices))
        .route("/me/listeners", post(approve_listener))
        .route("/me/listeners/{id}", delete(stop_listener))
        .route("/me/listener", get(listener))
}

pub(super) async fn config(Extension(mode): Extension<LoginMode>) -> Json<Value> {
    Json(match &mode {
        LoginMode::Intranet(origin) => json!({"mode":"intranet","origin":origin.as_ref()}),
        _ => json!({"mode":mode.deployment()}),
    })
}

type Body<T> = Result<Json<T>, JsonRejection>;
static PUBLIC: Semaphore = Semaphore::const_new(4);

struct Write<const ANONYMOUS: bool> {
    key: Hash,
    request: Uuid,
}

impl<const ANONYMOUS: bool> FromRequestParts<App> for Write<ANONYMOUS> {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, _: &App) -> ResponseResult<Self> {
        if parts.headers.contains_key("x-owner-authorization")
            || (ANONYMOUS && parts.headers.contains_key(header::AUTHORIZATION))
        {
            return Err(Error::Unauthenticated.into());
        }
        let raw = single_header(&parts.headers, "idempotency-key").ok_or(Error::Invalid)?;
        Ok(Self {
            key: key_hash(raw)?,
            request: *parts.extensions.get::<Uuid>().ok_or(Error::Unavailable)?,
        })
    }
}

async fn sign_in<const REGISTER: bool>(
    State(app): State<App>,
    write: Write<true>,
    body: Body<SignIn>,
) -> ResponseResult<(StatusCode, Json<Outcome>)> {
    let Json(form) = body.map_err(|_| Error::Invalid)?;
    let _permit = PUBLIC.try_acquire().map_err(|_| Error::Limited)?;
    let result = app
        .db
        .password_login(form, REGISTER, write.key, write.request)
        .await?;
    Ok((StatusCode::CREATED, Json(result)))
}

async fn start(
    State(app): State<App>,
    write: Write<true>,
    body: Body<Device>,
) -> ResponseResult<(StatusCode, Json<Ticket>)> {
    let Json(device) = body.map_err(|_| Error::Invalid)?;
    let _permit = PUBLIC.try_acquire().map_err(|_| Error::Limited)?;
    Ok((
        StatusCode::CREATED,
        Json(app.db.start_device(device, write.key).await?),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Redeem {
    device_code: String,
}

async fn poll(
    State(app): State<App>,
    write: Write<true>,
    body: Body<Redeem>,
) -> ResponseResult<Json<Poll>> {
    let Json(input) = body.map_err(|_| Error::Invalid)?;
    let _permit = PUBLIC.try_acquire().map_err(|_| Error::Limited)?;
    Ok(Json(
        app.db
            .poll_device(&input.device_code, write.key, write.request)
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    user_code: String,
}

async fn review(
    State(app): State<App>,
    Auth(login): Auth,
    _: Write<false>,
    body: Body<Review>,
) -> ResponseResult<Json<DeviceReview>> {
    let Json(input) = body.map_err(|_| Error::Invalid)?;
    Ok(Json(app.db.review_device(&login, input.user_code).await?))
}

async fn decide(
    State(app): State<App>,
    Auth(login): Auth,
    write: Write<false>,
    body: Body<Decision>,
) -> ResponseResult<(StatusCode, Json<Value>)> {
    let Json(decision) = body.map_err(|_| Error::Invalid)?;
    let status = app
        .db
        .decide_device(&login, decision, write.key, write.request)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({"status":status}))))
}

async fn devices(State(app): State<App>, Auth(login): Auth) -> ResponseResult<Json<Value>> {
    Ok(Json(
        json!({"devices":app.db.device_sessions(&login).await?}),
    ))
}

async fn approve_listener(
    State(app): State<App>,
    Auth(login): Auth,
    write: Write<false>,
    body: Body<ListenerRule>,
) -> ResponseResult<(StatusCode, Json<Value>)> {
    let Json(rule) = body.map_err(|_| Error::Invalid)?;
    let id = app
        .db
        .allow_listener(&login, rule, write.key, write.request)
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"status":"approved","approval_id":id})),
    ))
}

async fn stop_listener(
    State(app): State<App>,
    Auth(login): Auth,
    write: Write<false>,
    Path(id): Path<Uuid>,
) -> ResponseResult<Json<Value>> {
    app.db
        .stop_listener(&login, id, write.key, write.request)
        .await?;
    Ok(Json(json!({"status":"notify_only"})))
}

async fn listener(State(app): State<App>, Auth(session): Auth) -> ResponseResult<Json<Value>> {
    Ok(Json(app.db.listener_policy(&session).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

async fn disconnect(
    State(app): State<App>,
    Auth(session): Auth,
    write: Write<false>,
    body: Body<Empty>,
) -> ResponseResult<Json<Value>> {
    let Json(Empty {}) = body.map_err(|_| Error::Invalid)?;
    app.db.disconnect_device(&session, write.request).await?;
    Ok(Json(json!({"status":"disconnected"})))
}
