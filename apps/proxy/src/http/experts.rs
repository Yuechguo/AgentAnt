use super::{App, ResponseResult, flow::Call};
use ant_postgres::experts;
use axum::{
    Json, Router,
    extract::{Path, Query},
    routing::{delete, get, post},
};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/groups/{g}/experts", get(directory))
        .route("/groups/{g}/experts/policies", get(policies).post(approve))
        .route("/groups/{g}/experts/policies/{id}", delete(revoke))
        .route("/groups/{g}/experts/exposure", post(expose))
        .route("/groups/{g}/experts/exposure/{id}", delete(stop))
        .route("/groups/{g}/experts/questions", get(questions).post(ask))
        .route("/groups/{g}/experts/questions/{id}/cases", get(cases))
        .route("/groups/{g}/experts/questions/{id}/answer", post(answer))
        // Only the internal source owner operates on the release envelope.
        .route("/groups/{g}/triage/releases", post(publish))
        .route("/groups/{g}/triage/releases/{id}", delete(withdraw))
}

type Reply = ResponseResult<Json<Value>>;

async fn directory(call: Call, Path(g): Path<String>) -> Reply {
    Ok(Json(
        experts::directory(call.open_support(&g).await?).await?,
    ))
}

async fn policies(call: Call, Path(g): Path<String>) -> Reply {
    Ok(Json(experts::policies(call.open_support(&g).await?).await?))
}

async fn approve(call: Call, Path(g): Path<String>, Json(input): Json<experts::Policy>) -> Reply {
    let flow = call.open_support(&g).await?;
    Ok(Json(experts::approve(flow, input).await?))
}

async fn revoke(call: Call, Path((g, id)): Path<(String, Uuid)>) -> Reply {
    Ok(Json(
        experts::revoke(call.open_support(&g).await?, id).await?,
    ))
}

async fn expose(call: Call, Path(g): Path<String>, Json(input): Json<experts::Exposure>) -> Reply {
    let flow = call.open_support(&g).await?;
    Ok(Json(experts::expose(flow, input).await?))
}

async fn stop(call: Call, Path((g, id)): Path<(String, Uuid)>) -> Reply {
    Ok(Json(experts::stop(call.open_support(&g).await?, id).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    after: Option<Uuid>,
}

async fn questions(call: Call, Path(g): Path<String>, Query(page): Query<Page>) -> Reply {
    let flow = call.open_support(&g).await?;
    Ok(Json(experts::list_questions(flow, page.after).await?))
}

async fn ask(call: Call, Path(g): Path<String>, Json(input): Json<experts::Question>) -> Reply {
    let flow = call.open_support(&g).await?;
    Ok(Json(experts::ask(flow, input).await?))
}

async fn cases(call: Call, Path((g, id)): Path<(String, Uuid)>) -> Reply {
    Ok(Json(
        experts::cases(call.open_support(&g).await?, id).await?,
    ))
}

async fn answer(
    call: Call,
    Path((g, id)): Path<(String, Uuid)>,
    Json(input): Json<experts::Answer>,
) -> Reply {
    let flow = call.open_support(&g).await?;
    Ok(Json(experts::answer(flow, id, input).await?))
}

async fn publish(call: Call, Path(g): Path<String>, Json(input): Json<experts::Release>) -> Reply {
    let flow = call.open(&g).await?;
    Ok(Json(experts::publish(flow, input).await?))
}

async fn withdraw(call: Call, Path((g, id)): Path<(String, Uuid)>) -> Reply {
    Ok(Json(experts::withdraw(call.open(&g).await?, id).await?))
}
