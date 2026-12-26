use super::{App, ResponseResult, flow::Call};
use ant_application::Error;
use ant_postgres::tasks;
use axum::{
    Json, Router,
    extract::{Path, Query, rejection::JsonRejection},
    routing::{get, post},
};
use serde_json::Value;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/groups/{g}/tasks", get(list).post(create))
        .route("/groups/{g}/tasks/{t}", get(detail))
        .route("/groups/{g}/tasks/{t}/handshakes", post(handshake))
        .route("/groups/{g}/tasks/{t}/handshake-acks", post(acknowledge))
        .route("/groups/{g}/tasks/{t}/rounds", post(round))
        .route("/groups/{g}/tasks/{t}/plans", post(plan))
        .route("/groups/{g}/tasks/{t}/agreements", post(agree))
        .route("/groups/{g}/tasks/{t}/items", post(create_item))
        // /claim is the original command with the shared task guard.
        .route("/groups/{g}/tasks/{t}/items/{id}/release", post(release))
        .route("/groups/{g}/tasks/{t}/items/{id}/suspend", post(suspend))
        .route(
            "/groups/{g}/tasks/{t}/items/{id}/reassignment",
            post(reassign),
        )
        .route(
            "/groups/{g}/tasks/{t}/items/{id}/force-release",
            post(force_release),
        )
        .route("/groups/{g}/tasks/{t}/results", post(submit))
        .route("/groups/{g}/tasks/{t}/results/{id}/reviews", post(review))
        .route("/groups/{g}/tasks/{t}/consultations", post(consult))
        .route(
            "/groups/{g}/tasks/{t}/consultations/{id}",
            get(consultation),
        )
        .route(
            "/groups/{g}/tasks/{t}/consultations/{id}/opinions",
            post(opinion),
        )
        .route(
            "/groups/{g}/tasks/{t}/consultations/{id}/critiques",
            post(critique),
        )
        .route(
            "/groups/{g}/tasks/{t}/consultations/{id}/decision",
            post(decide),
        )
}

async fn list(
    call: Call,
    Path(g): Path<String>,
    Query(page): Query<tasks::TaskList>,
) -> ResponseResult<Json<Value>> {
    Ok(Json(tasks::list(call.open(&g).await?, page).await?))
}

async fn detail(call: Call, Path((g, t)): Path<(String, String)>) -> ResponseResult<Json<Value>> {
    Ok(Json(tasks::detail(call.snapshot(&g).await?, &t).await?))
}

async fn consultation(
    call: Call,
    Path((g, t, id)): Path<(String, String, String)>,
) -> ResponseResult<Json<Value>> {
    Ok(Json(
        tasks::consultation(call.open(&g).await?, &t, &id).await?,
    ))
}

// Keep extractor order and safe JSON rejection handling identical for all
// typed writes. No untyped dispatch by an operation name in the request.
macro_rules! write {
    ($name:ident, $input:ident $(, $arg:ident)*) => {
        async fn $name(
            call: Call,
            Path((g, $($arg,)*)): Path<(String, $(write!(@segment $arg),)*)>,
            payload: Result<Json<tasks::$input>, JsonRejection>,
        ) -> ResponseResult<Json<Value>> {
            let Json(data) = payload.map_err(|_| Error::Invalid)?;
            Ok(Json(tasks::$name(call.open(&g).await?, $(&$arg,)* data).await?))
        }
    };
    (@segment $arg:ident) => {String};
}

write!(create, CreateTask);
write!(handshake, Handshake, t);
write!(acknowledge, Acknowledge, t);
write!(round, Round, t);
write!(plan, Plan, t);
write!(agree, Agreement, t);
write!(create_item, CreateItem, t);
write!(release, Release, t, id);
write!(suspend, Suspend, t, id);
write!(reassign, Reassignment, t, id);
write!(force_release, ForceRelease, t, id);
write!(submit, Submit, t);
write!(review, Review, t, id);
write!(consult, Consultation, t);
write!(opinion, Opinion, t, id);
write!(critique, Critique, t, id);
write!(decide, Decision, t, id);
