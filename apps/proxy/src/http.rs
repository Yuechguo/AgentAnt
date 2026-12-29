mod access;
mod contexts;
mod experts;
mod flow;
mod identity;
mod ingest;
mod knowledge;
mod library;
mod limits;
mod models;
mod portal;
mod quick;
mod receipts;
mod registry;
pub(crate) mod sse;
mod tasks;
mod workflows;

use ant_application::identity::{IdentityStore, key_hash};
use ant_application::reads::Queries;
use ant_application::{
    Claim, Command, CommandKey, Error, Operation, Receipt, SendMessage, SessionKey, execute,
    resolve,
};
use ant_postgres::Database;
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, FromRequestParts, Path, Request, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header, request::Parts},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sse::events;
use std::time::Duration;
use tokio::{sync::watch, time::timeout};
use tower_http::services::ServeDir;
use uuid::Uuid;

#[derive(Clone)]
struct App {
    db: Database,
    streams: sse::Subscriptions,
    group_key: bool,
}

pub fn router(
    db: Database,
    drain: watch::Receiver<bool>,
    intranet: bool,
    group_key: bool,
) -> Router {
    let app = App {
        streams: sse::Subscriptions::new(db.clone(), drain),
        db,
        group_key: intranet && group_key,
    };
    let self_service = if intranet {
        access::routes()
            .merge(portal::routes())
            .merge(if app.group_key {
                quick::routes()
            } else {
                Router::new()
            })
            // Includes two 1 KiB literals with worst-case JSON escaping.
            .layer(DefaultBodyLimit::max(16 * 1024))
    } else {
        Router::new()
    };
    let api = Router::new()
        .route("/capabilities", get(capabilities))
        .route("/access/config", get(access::config))
        .merge(self_service)
        .merge(identity::routes())
        .merge(flow::routes())
        .merge(knowledge::routes())
        .merge(receipts::routes())
        .merge(contexts::routes())
        .merge(tasks::routes())
        .merge(library::routes())
        .merge(registry::routes())
        .merge(workflows::routes())
        .merge(experts::routes())
        .merge(models::routes())
        .route("/groups/{g}/members", get(members))
        .route("/groups/{g}/messages", post(send))
        .route("/groups/{g}/tasks/{t}/items/{id}/claim", post(claim))
        .route("/operations/resolve", post(resolve_operation))
        .route("/events", get(events))
        .layer(middleware::from_fn_with_state(app.clone(), limits::guard))
        .layer(middleware::from_fn_with_state(
            app.clone(),
            quick::authenticate,
        ))
        // Allow escaped JSON for a 64 KiB UTF-8 body; validate decoded size separately.
        .layer(DefaultBodyLimit::max(6 * 65536 + 4096));
    Router::new()
        .route("/healthz", get(async || Json(json!({"status": "ok"}))))
        .route("/readyz", get(ready))
        .route("/", get(async || Redirect::temporary("/console/")))
        .nest_service("/console", ServeDir::new("apps/console/dist"))
        .nest("/ant/v1", api)
        .merge(models::gateway())
        .fallback(async || Failure(Error::NotFound))
        .layer(middleware::from_fn(bound_request))
        .with_state(app)
}

pub fn ingest_router(db: Database) -> Router {
    ingest::routes()
        .with_state(db)
        .layer(middleware::from_fn(bound_request))
}

async fn bound_request(mut req: Request, next: Next) -> Response {
    let request_id = Uuid::new_v4();
    req.extensions_mut().insert(request_id);
    let mut response = timeout(Duration::from_secs(8), next.run(req))
        .await
        .unwrap_or_else(|_| Failure(Error::Unavailable).into_response());
    if let Some(error) = response.extensions_mut().remove::<Error>() {
        response = Failure(error).render(request_id);
    } else if response.status().is_client_error() {
        // Do not return raw path decoding or default method rejection text.
        let status = response.status();
        let error = if status == StatusCode::NOT_FOUND {
            Error::NotFound
        } else {
            Error::Invalid
        };
        let mut safe = Failure(error).render(request_id);
        *safe.status_mut() = match status {
            StatusCode::UNPROCESSABLE_ENTITY | StatusCode::UNSUPPORTED_MEDIA_TYPE => {
                StatusCode::BAD_REQUEST
            }
            _ => status,
        };
        if let Some(allow) = response.headers_mut().remove(header::ALLOW) {
            safe.headers_mut().insert(header::ALLOW, allow);
        }
        response = safe;
    }
    response.headers_mut().insert(
        "x-request-id",
        header::HeaderValue::from_str(&request_id.to_string()).expect("ASCII UUID"),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

struct Failure(Error);
type ResponseResult<T> = Result<T, Failure>;

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self(error)
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        // Defer rendering to the outer request boundary so extractor errors,
        // handler errors and timeouts all carry the same server-generated ID.
        (StatusCode::INTERNAL_SERVER_ERROR, Extension(self.0)).into_response()
    }
}

impl Failure {
    fn render(self, request_id: Uuid) -> Response {
        use Error::*;
        let (status, message) = match self.0 {
            Invalid => (
                StatusCode::BAD_REQUEST,
                "Check the request fields and idempotency key.",
            ),
            Unauthenticated => (StatusCode::UNAUTHORIZED, "A current session is required."),
            Forbidden => (StatusCode::FORBIDDEN, "This action is not allowed."),
            NotFound => (StatusCode::NOT_FOUND, "Resource not found."),
            KeyConflict => (
                StatusCode::CONFLICT,
                "This key was used for a different request.",
            ),
            IdentityConflict => (
                StatusCode::CONFLICT,
                "This identity operation conflicts with current state.",
            ),
            ClaimConflict => (StatusCode::CONFLICT, "This item is no longer available."),
            Conflict => (
                StatusCode::CONFLICT,
                "The operation conflicts with current state.",
            ),
            Limited => (
                StatusCode::TOO_MANY_REQUESTS,
                "Capacity exceeded. Retry later.",
            ),
            Stale => (
                StatusCode::PRECONDITION_FAILED,
                "Refresh the plan and work item.",
            ),
            BadCursor => (
                StatusCode::GONE,
                "Refresh the current view before resuming.",
            ),
            Expired => (
                StatusCode::GONE,
                "Retry window closed. Reconcile the original operation.",
            ),
            Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "Service unavailable. Resolve uncertain writes before retrying.",
            ),
        };
        let retryable = matches!(self.0, Unavailable | Limited);
        let mut response = (
            status,
            Json(json!({
                "code": self.0.to_string(), "request_id": request_id,
                "retryable": retryable, "safe_message": message
            })),
        )
            .into_response();
        if retryable {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, header::HeaderValue::from_static("1"));
        }
        response
    }
}

fn single_header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(first)
}

struct Auth(SessionKey);

impl<S: Sync> FromRequestParts<S> for Auth {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> ResponseResult<Self> {
        if let Some(signed) = parts.extensions.get::<SessionKey>() {
            return Ok(Self(signed.clone()));
        }
        let bearer = single_header(&parts.headers, "authorization")
            .and_then(|s| s.strip_prefix("Bearer "))
            .ok_or(Error::Unauthenticated)?;
        Ok(Self(SessionKey::from_bearer(bearer)?))
    }
}

fn key(headers: &HeaderMap, operation: Operation, request_id: Uuid) -> ResponseResult<CommandKey> {
    let value = single_header(headers, "idempotency-key").ok_or(Error::Invalid)?;
    Ok(CommandKey::new(operation, value, request_id)?)
}

async fn capabilities(State(app): State<App>) -> Json<Value> {
    let mut features = vec![
        "direct_messages",
        "inbox",
        "claim",
        "resolve",
        "events",
        "identity",
        "group_messages",
        "task_messages",
        "message_threads",
        "conversation_history",
        "receipts",
        "tasks",
        "knowledge",
        "contexts",
        "bootstrap",
        "library",
        "experts",
        "model_controls",
        "pinned_references",
        "audit",
        "registry",
        "workflows",
    ];
    if app.group_key {
        features.push("group_key_join");
    }
    Json(json!({
        "api_version": "1",
        "min_client_version": "0.1.0",
        "event_schema_versions": [1],
        "features": features
    }))
}

async fn ready(State(app): State<App>) -> ResponseResult<Json<Value>> {
    app.db.ready().await?;
    Ok(Json(json!({"status": "ready"})))
}

async fn members(
    State(app): State<App>,
    Auth(session): Auth,
    Path(group): Path<String>,
) -> ResponseResult<Json<Value>> {
    Ok(Json(
        json!({"members": app.db.members(&session, &group).await?}),
    ))
}

async fn send(
    State(app): State<App>,
    Auth(session): Auth,
    Extension(request_id): Extension<Uuid>,
    Path(group_id): Path<String>,
    headers: HeaderMap,
    payload: Result<Json<SendMessage>, JsonRejection>,
) -> ResponseResult<(StatusCode, Json<Receipt>)> {
    let mut key = key(&headers, Operation::SendMessage { group_id }, request_id)?;
    let Json(message) = payload.map_err(|_| Error::Invalid)?;
    if headers.contains_key(header::IF_MATCH) {
        if !app.group_key
            || !matches!(message.target, ant_application::Target::Group { .. })
            || message.thread_id.is_some()
            || message.reply_to.is_some()
        {
            return Err(Error::Invalid.into());
        }
        key.roster_version = Some(quick::roster_version(&headers)?);
    }
    if session.signer().is_some()
        && (message.task().is_some()
            || !message.asset_refs.is_empty()
            || !message.context_refs.is_empty())
    {
        return Err(Error::Forbidden.into());
    }
    let result = execute(&app.db, &session, key, Command::Send(message)).await?;
    Ok((StatusCode::CREATED, Json(result)))
}

async fn claim(
    State(app): State<App>,
    Auth(session): Auth,
    Extension(request_id): Extension<Uuid>,
    Path((group_id, task_id, item_id)): Path<(String, String, String)>,
    headers: HeaderMap,
    payload: Result<Json<Claim>, JsonRejection>,
) -> ResponseResult<Json<Receipt>> {
    let key = key(
        &headers,
        Operation::ClaimItem {
            group_id,
            task_id,
            item_id,
        },
        request_id,
    )?;
    let Json(input) = payload.map_err(|_| Error::Invalid)?;
    Ok(Json(
        execute(&app.db, &session, key, Command::Claim(input)).await?,
    ))
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Lookup {
    Agent(Operation),
    Owner(identity::Lookup),
    Extended(ActionLookup),
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum ActionLookup {
    Action {
        group_id: String,
        action: String,
        target: String,
    },
}

async fn resolve_operation(
    State(app): State<App>,
    Auth(session): Auth,
    Extension(request_id): Extension<Uuid>,
    headers: HeaderMap,
    payload: Result<Json<Lookup>, JsonRejection>,
) -> ResponseResult<Response> {
    let Json(operation) = payload.map_err(|_| Error::Invalid)?;
    match operation {
        Lookup::Agent(operation) => {
            let result = resolve(&app.db, &session, key(&headers, operation, request_id)?).await?;
            Ok(Json(result).into_response())
        }
        Lookup::Extended(ActionLookup::Action {
            group_id,
            action,
            target,
        }) => {
            if !ant_application::identifier(&group_id) {
                return Err(Error::Invalid.into());
            }
            let key = key_hash(single_header(&headers, "idempotency-key").ok_or(Error::Invalid)?)?;
            let flow = app
                .db
                .flow(
                    &session,
                    None,
                    Some(key),
                    request_id,
                    ant_postgres::flow::Scope::Mail(&group_id),
                )
                .await?;
            Ok(Json(flow.resolve(&action, &target).await?).into_response())
        }
        Lookup::Owner(identity::Lookup::Owner { action }) => {
            if session.signer().is_some() {
                return Err(Error::Forbidden.into());
            }
            let key = key_hash(single_header(&headers, "idempotency-key").ok_or(Error::Invalid)?)?;
            let result = app.db.lookup_owner(&session, action, key).await?;
            Ok(Json(match result {
                Some(receipt) => json!({"status":"committed","result":receipt}),
                None => json!({"status":"unknown"}),
            })
            .into_response())
        }
    }
}
