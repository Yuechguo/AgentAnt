use super::{App, ResponseResult, flow::Call};
use ant_postgres::contexts::{self as store, Grant, Publish, Request};
use axum::{
    Json, Router,
    extract::{Path, Query},
    routing::{delete, get},
};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

type Reply = ResponseResult<Json<Value>>;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/groups/{g}/contexts", get(list).post(publish))
        .route("/groups/{g}/contexts/{id}", get(expand).delete(revoke))
        .route("/groups/{g}/contexts/{id}/changes", get(changes))
        .route("/groups/{g}/context-requests", get(requests).post(request))
        .route("/groups/{g}/context-requests/{id}", delete(cancel))
        .route("/groups/{g}/grants", get(grants).post(grant))
        .route("/groups/{g}/grants/{id}", delete(revoke_grant))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page<T> {
    task_id: String,
    after: Option<T>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Version {
    version: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct After {
    after: i64,
}

async fn publish(call: Call, Path(g): Path<String>, Json(input): Json<Publish>) -> Reply {
    Ok(Json(
        store::publish(call.open(&g).await?, input, call.if_match.as_deref()).await?,
    ))
}

async fn list(call: Call, Path(g): Path<String>, Query(page): Query<Page<String>>) -> Reply {
    Ok(Json(
        store::list(call.open(&g).await?, &page.task_id, page.after.as_deref()).await?,
    ))
}

async fn expand(
    call: Call,
    Path((g, id)): Path<(String, String)>,
    Query(q): Query<Version>,
) -> Reply {
    Ok(Json(
        store::get(call.open(&g).await?, &id, q.version).await?,
    ))
}

async fn changes(
    call: Call,
    Path((g, id)): Path<(String, String)>,
    Query(q): Query<After>,
) -> Reply {
    Ok(Json(
        store::changes(call.open(&g).await?, &id, q.after).await?,
    ))
}

async fn revoke(call: Call, Path((g, id)): Path<(String, String)>) -> Reply {
    Ok(Json(
        store::revoke(call.open(&g).await?, &id, call.if_match.as_deref()).await?,
    ))
}

async fn request(call: Call, Path(g): Path<String>, Json(input): Json<Request>) -> Reply {
    Ok(Json(store::request(call.open(&g).await?, input).await?))
}

async fn requests(call: Call, Path(g): Path<String>, Query(page): Query<Page<Uuid>>) -> Reply {
    Ok(Json(
        store::requests(call.open(&g).await?, &page.task_id, page.after).await?,
    ))
}

async fn cancel(call: Call, Path((g, id)): Path<(String, Uuid)>) -> Reply {
    Ok(Json(store::cancel(call.open(&g).await?, id).await?))
}

async fn grant(call: Call, Path(g): Path<String>, Json(input): Json<Grant>) -> Reply {
    Ok(Json(store::grant(call.open(&g).await?, input).await?))
}

async fn grants(call: Call, Path(g): Path<String>, Query(page): Query<Page<Uuid>>) -> Reply {
    Ok(Json(
        store::grants(call.open(&g).await?, &page.task_id, page.after).await?,
    ))
}

async fn revoke_grant(call: Call, Path((g, id)): Path<(String, Uuid)>) -> Reply {
    Ok(Json(store::revoke_grant(call.open(&g).await?, id).await?))
}
