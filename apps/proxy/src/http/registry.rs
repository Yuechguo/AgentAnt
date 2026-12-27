use super::{App, ResponseResult, flow::Call};
use ant_postgres::registry;
use axum::{
    Json, Router,
    extract::{Path, Query},
    routing::{get, post},
};
use serde_json::Value;
use uuid::Uuid;

type Reply = ResponseResult<Json<Value>>;
type GroupId = Path<(String, Uuid)>;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/groups/{g}/registry", get(directory).post(publish))
        .route("/groups/{g}/registry/access", get(requests))
        .route("/groups/{g}/registry/access/{request}", post(decide))
        .route(
            "/groups/{g}/registry/{service}",
            get(details).delete(withdraw),
        )
        .route("/groups/{g}/registry/{service}/access", post(ask))
        .route("/groups/{g}/registry/{service}/heartbeat", post(heartbeat))
}

async fn directory(call: Call, Path(g): Path<String>, Query(q): Query<registry::Search>) -> Reply {
    Ok(Json(registry::directory(call.open(&g).await?, q).await?))
}

async fn publish(call: Call, Path(g): Path<String>, Json(body): Json<registry::Publish>) -> Reply {
    Ok(Json(registry::publish(call.open(&g).await?, body).await?))
}

async fn details(call: Call, Path((g, id)): GroupId) -> Reply {
    Ok(Json(registry::details(call.open(&g).await?, id).await?))
}

async fn withdraw(call: Call, Path((g, id)): GroupId) -> Reply {
    Ok(Json(registry::withdraw(call.open(&g).await?, id).await?))
}

async fn heartbeat(
    call: Call,
    Path((g, id)): GroupId,
    Json(body): Json<registry::Heartbeat>,
) -> Reply {
    Ok(Json(
        registry::heartbeat(call.open(&g).await?, id, body).await?,
    ))
}

async fn ask(
    call: Call,
    Path((g, id)): GroupId,
    Json(body): Json<registry::AccessRequest>,
) -> Reply {
    Ok(Json(registry::ask(call.open(&g).await?, id, body).await?))
}

async fn requests(
    call: Call,
    Path(g): Path<String>,
    Query(q): Query<registry::AccessFilter>,
) -> Reply {
    Ok(Json(registry::requests(call.open(&g).await?, q).await?))
}

async fn decide(call: Call, Path((g, id)): GroupId, Json(body): Json<registry::Decision>) -> Reply {
    Ok(Json(
        registry::decide(call.open(&g).await?, id, body).await?,
    ))
}
