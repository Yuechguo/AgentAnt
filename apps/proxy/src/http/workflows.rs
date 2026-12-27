use super::{App, ResponseResult, flow::Call};
use ant_application::workflows::{Action, Approval, Control, Draft, Spec};
use ant_postgres::{
    registry::Heartbeat,
    workflows::{self as store, Cursor, Event, Grant, Page, Trigger},
};
use axum::{
    Json, Router,
    extract::{Path, Query},
    routing::{delete, get, post},
};
use serde_json::Value;
use uuid::Uuid;

type Reply = ResponseResult<Json<Value>>;
type GroupId = Path<(String, Uuid)>;
type RequestId = Path<(String, Uuid, Uuid)>;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/groups/{g}/workflows", get(list).post(start))
        .route("/groups/{g}/workflows/{run}", get(show))
        .route("/groups/{g}/workflows/{run}/events", get(events))
        .route("/groups/{g}/workflows/{run}/control", post(control))
        .route("/groups/{g}/workflows/{run}/draft", post(draft))
        .route("/groups/{g}/workflows/{run}/approve", post(approve))
        .route("/groups/{g}/workflow-triggers", get(triggers).post(trigger))
        .route(
            "/groups/{g}/workflow-triggers/{trigger}",
            delete(stop_trigger),
        )
        .route("/groups/{g}/workflow-triggers/{trigger}/events", post(fire))
        .route("/groups/{g}/runtime/grants", get(grants).post(grant))
        .route("/groups/{g}/runtime/grants/{grant}", delete(revoke))
        .route("/groups/{g}/runtime/{service}/heartbeat", post(heartbeat))
        .route("/groups/{g}/runtime/{service}/requests", get(queue))
        .route(
            "/groups/{g}/runtime/{service}/requests/{request}",
            get(request).post(act),
        )
}

async fn list(call: Call, Path(g): Path<String>, Query(q): Query<Page>) -> Reply {
    Ok(Json(store::list(call.snapshot(&g).await?, q).await?))
}

async fn start(call: Call, Path(g): Path<String>, Json(body): Json<Spec>) -> Reply {
    Ok(Json(store::start(call.open(&g).await?, body).await?))
}

async fn show(call: Call, Path((g, id)): GroupId) -> Reply {
    Ok(Json(store::show(call.snapshot(&g).await?, id).await?))
}

async fn events(call: Call, Path((g, id)): GroupId, Query(cursor): Query<Cursor>) -> Reply {
    Ok(Json(
        store::events(call.snapshot(&g).await?, id, cursor).await?,
    ))
}

async fn control(call: Call, Path((g, id)): GroupId, Json(body): Json<Control>) -> Reply {
    Ok(Json(store::control(call.open(&g).await?, id, body).await?))
}

async fn draft(call: Call, Path((g, id)): GroupId, Json(body): Json<Draft>) -> Reply {
    Ok(Json(store::draft(call.open(&g).await?, id, body).await?))
}

async fn approve(call: Call, Path((g, id)): GroupId, Json(body): Json<Approval>) -> Reply {
    Ok(Json(store::approve(call.open(&g).await?, id, body).await?))
}

async fn triggers(call: Call, Path(g): Path<String>) -> Reply {
    Ok(Json(store::triggers(call.open(&g).await?).await?))
}

async fn trigger(call: Call, Path(g): Path<String>, Json(input): Json<Trigger>) -> Reply {
    Ok(Json(
        store::create_trigger(call.open(&g).await?, input).await?,
    ))
}

async fn stop_trigger(call: Call, Path((g, id)): GroupId) -> Reply {
    Ok(Json(store::stop_trigger(call.open(&g).await?, id).await?))
}

async fn fire(call: Call, Path((g, id)): GroupId, Json(input): Json<Event>) -> Reply {
    Ok(Json(store::fire(call.open(&g).await?, id, input).await?))
}

async fn grants(call: Call, Path(g): Path<String>) -> Reply {
    Ok(Json(store::grants(call.open(&g).await?).await?))
}

async fn grant(call: Call, Path(g): Path<String>, Json(input): Json<Grant>) -> Reply {
    Ok(Json(store::grant(call.open(&g).await?, input).await?))
}

async fn revoke(call: Call, Path((g, id)): GroupId) -> Reply {
    Ok(Json(store::revoke(call.open(&g).await?, id).await?))
}

async fn heartbeat(call: Call, Path((g, s)): GroupId, Json(input): Json<Heartbeat>) -> Reply {
    Ok(Json(call.runtime(&g, s).await?.heartbeat(input).await?))
}

async fn queue(call: Call, Path((g, s)): GroupId, Query(q): Query<Page>) -> Reply {
    Ok(Json(call.runtime(&g, s).await?.queue(q).await?))
}

async fn request(call: Call, Path((g, s, id)): RequestId) -> Reply {
    Ok(Json(call.runtime(&g, s).await?.show(id).await?))
}

async fn act(call: Call, Path((g, s, id)): RequestId, Json(input): Json<Action>) -> Reply {
    Ok(Json(call.runtime(&g, s).await?.act(id, input).await?))
}
