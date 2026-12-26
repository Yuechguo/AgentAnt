use super::{App, ResponseResult, flow::Call};
use ant_postgres::knowledge::{self as store, Approval, Expand, Register, Search};
use axum::{
    Json, Router,
    extract::{Path, Query},
    routing::{delete, get, post},
};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

type Reply = ResponseResult<Json<Value>>;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/groups/{g}/sources", post(register).get(list))
        .route("/groups/{g}/sources/preview", post(preview))
        .route("/groups/{g}/sources/{id}/previews/{preview}", get(inspect))
        .route("/groups/{g}/sources/{id}/approvals", post(approve))
        .route("/groups/{g}/sources/{id}/sync", post(sync))
        .route("/groups/{g}/sources/{id}/runs/{run}", get(progress))
        .route("/groups/{g}/sources/{id}/runs/{run}/cancel", post(cancel))
        .route("/groups/{g}/sources/{id}", delete(withdraw))
        .route("/groups/{g}/knowledge/search", post(search))
        .route("/groups/{g}/assets/{id}/versions/{v}", get(expand))
        .route("/groups/{g}/context/bootstrap", post(bootstrap))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    source_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bootstrap {
    task_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

async fn register(call: Call, Path(g): Path<String>, Json(input): Json<Register>) -> Reply {
    Ok(Json(store::register(call.open(&g).await?, input).await?))
}

async fn list(call: Call, Path(g): Path<String>) -> Reply {
    Ok(Json(store::sources(call.open(&g).await?).await?))
}

async fn preview(call: Call, Path(g): Path<String>, Json(input): Json<Preview>) -> Reply {
    Ok(Json(
        store::preview(call.open(&g).await?, &input.source_id, false).await?,
    ))
}

async fn sync(call: Call, Path((g, id)): Path<(String, String)>, Json(_): Json<Empty>) -> Reply {
    Ok(Json(store::preview(call.open(&g).await?, &id, true).await?))
}

async fn inspect(call: Call, Path((g, id, preview)): Path<(String, String, Uuid)>) -> Reply {
    Ok(Json(
        store::inspect(call.open(&g).await?, &id, preview).await?,
    ))
}

async fn approve(
    call: Call,
    Path((g, id)): Path<(String, String)>,
    Json(input): Json<Approval>,
) -> Reply {
    Ok(Json(
        store::approve(call.open(&g).await?, &id, input).await?,
    ))
}

async fn progress(call: Call, Path((g, id, run)): Path<(String, String, Uuid)>) -> Reply {
    Ok(Json(store::progress(call.open(&g).await?, &id, run).await?))
}

async fn cancel(
    call: Call,
    Path((g, id, run)): Path<(String, String, Uuid)>,
    Json(_): Json<Empty>,
) -> Reply {
    Ok(Json(store::cancel(call.open(&g).await?, &id, run).await?))
}

async fn withdraw(call: Call, Path((g, id)): Path<(String, String)>) -> Reply {
    Ok(Json(store::withdraw(call.open(&g).await?, &id).await?))
}

async fn search(call: Call, Path(g): Path<String>, Json(input): Json<Search>) -> Reply {
    Ok(Json(store::search(call.open(&g).await?, input).await?))
}

async fn expand(
    call: Call,
    Path((g, id, v)): Path<(String, String, String)>,
    Query(input): Query<Expand>,
) -> Reply {
    Ok(Json(
        store::expand(call.open(&g).await?, &id, &v, input).await?,
    ))
}

async fn bootstrap(call: Call, Path(g): Path<String>, Json(input): Json<Bootstrap>) -> Reply {
    Ok(Json(
        store::bootstrap(call.snapshot(&g).await?, &input.task_id).await?,
    ))
}
