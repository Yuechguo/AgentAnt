use super::{App, ResponseResult, flow::Call};
use ant_postgres::library;
use axum::{
    Json, Router,
    extract::{Path, Query},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

type Reply = ResponseResult<Json<Value>>;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/me/memories", get(memories).post(save))
        .route("/me/memories/{id}", get(memory).patch(edit).delete(forget))
        .route("/groups/{g}/assets/drafts", post(draft))
        .route("/groups/{g}/assets/{id}/versions/{v}/changes", get(changes))
        .route("/groups/{g}/reviews", get(reviews).post(review))
        .route("/groups/{g}/reviews/{id}/versions/{v}", get(packet))
        .route(
            "/groups/{g}/agents/{agent}/bindings",
            get(bindings).put(change_binding),
        )
        .route("/groups/{g}/agents/{agent}/bindings/install", post(install))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    after: Option<Uuid>,
}

async fn memories(call: Call, Query(page): Query<Page>) -> Reply {
    Ok(Json(
        library::memories(call.bound().await?, page.after).await?,
    ))
}

async fn save(call: Call, Json(input): Json<library::Memory>) -> Reply {
    Ok(Json(
        library::save_memory(call.bound().await?, input).await?,
    ))
}

async fn memory(call: Call, Path(id): Path<Uuid>) -> Reply {
    Ok(Json(library::memory(call.bound().await?, id).await?))
}

async fn edit(call: Call, Path(id): Path<Uuid>, Json(input): Json<library::Memory>) -> Reply {
    Ok(Json(
        library::change_memory(
            call.bound().await?,
            id,
            call.if_match.as_deref(),
            Some(input),
        )
        .await?,
    ))
}

async fn forget(call: Call, Path(id): Path<Uuid>) -> Reply {
    Ok(Json(
        library::change_memory(call.bound().await?, id, call.if_match.as_deref(), None).await?,
    ))
}

async fn draft(call: Call, Path(g): Path<String>, Json(input): Json<library::Draft>) -> Reply {
    Ok(Json(library::draft(call.open(&g).await?, input).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Compare {
    from: String,
}

async fn changes(
    call: Call,
    Path((g, id, v)): Path<(String, Uuid, String)>,
    Query(compare): Query<Compare>,
) -> Reply {
    Ok(Json(
        library::changes(call.open(&g).await?, id, &v, &compare.from).await?,
    ))
}

async fn reviews(call: Call, Path(g): Path<String>, Query(page): Query<Page>) -> Reply {
    Ok(Json(
        library::reviews(call.open(&g).await?, page.after).await?,
    ))
}

async fn review(call: Call, Path(g): Path<String>, Json(input): Json<library::Review>) -> Reply {
    Ok(Json(library::review(call.open(&g).await?, input).await?))
}

async fn packet(call: Call, Path((g, id, v)): Path<(String, Uuid, String)>) -> Reply {
    Ok(Json(library::packet(call.open(&g).await?, id, &v).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BindingFilter {
    task_id: Option<String>,
}

async fn bindings(
    call: Call,
    Path((g, agent)): Path<(String, String)>,
    Query(filter): Query<BindingFilter>,
) -> Reply {
    Ok(Json(
        library::bindings(call.open(&g).await?, &agent, filter.task_id.as_deref()).await?,
    ))
}

async fn change_binding(
    call: Call,
    Path((g, agent)): Path<(String, String)>,
    Json(input): Json<library::Binding>,
) -> Reply {
    Ok(Json(
        library::change_binding(call.open(&g).await?, &agent, input).await?,
    ))
}

async fn install(
    call: Call,
    Path((g, agent)): Path<(String, String)>,
    Json(input): Json<library::Install>,
) -> Reply {
    Ok(Json(
        library::install(call.open(&g).await?, &agent, input).await?,
    ))
}
