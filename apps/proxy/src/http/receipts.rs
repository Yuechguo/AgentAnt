use super::{App, ResponseResult, flow::Call};
use ant_postgres::receipts::{
    self as store, Empty, InboxQuery, Offset, Processing, Receipt, ThreadList, ThreadPage, Ticket,
};
use axum::{
    Json, Router,
    extract::{Path, Query},
    routing::{get, post},
};
use serde_json::Value;
use tokio::{
    sync::Semaphore,
    time::{Duration, Instant, sleep_until},
};
use uuid::Uuid;

type Reply = ResponseResult<Json<Value>>;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/groups/{g}/inbox", get(inbox))
        .route("/groups/{g}/inbox/offset", post(offset))
        .route("/groups/{g}/threads", get(threads))
        .route("/groups/{g}/threads/{id}/messages", get(thread_messages))
        .route("/groups/{g}/messages/{id}/receipts", get(receipts))
        .route("/groups/{g}/deliveries/{id}/receipts", post(receipt))
        .route("/groups/{g}/deliveries/{id}/lease", post(lease))
        .route(
            "/groups/{g}/deliveries/{id}/processing",
            get(question).post(process),
        )
        .route("/groups/{g}/inbox/automation/stop", post(stop))
}

/// Leave capacity for senders. Under pressure fall back to immediate
/// polling. No DB transaction, listener or connection is held while waiting.
static WAITERS: Semaphore = Semaphore::const_new(2);

async fn inbox(call: Call, Path(g): Path<String>, Query(query): Query<InboxQuery>) -> Reply {
    let deadline = Instant::now() + Duration::from_millis(u64::from(query.wait_ms));
    let permit = if query.wait_ms > 0 {
        WAITERS.try_acquire().ok()
    } else {
        None
    };
    loop {
        let page = store::inbox(call.mail(&g).await?, &query).await?;
        let now = Instant::now();
        if permit.is_none()
            || now >= deadline
            || !page["deliveries"].as_array().is_some_and(Vec::is_empty)
        {
            return Ok(Json(page));
        }
        sleep_until(deadline.min(now + Duration::from_millis(500))).await;
    }
}

async fn offset(call: Call, Path(g): Path<String>, Json(body): Json<Offset>) -> Reply {
    Ok(Json(store::offset(call.mail(&g).await?, body).await?))
}

async fn threads(call: Call, Path(g): Path<String>, Query(page): Query<ThreadList>) -> Reply {
    Ok(Json(store::threads(call.mail(&g).await?, page).await?))
}

async fn thread_messages(
    call: Call,
    Path((g, id)): Path<(String, Uuid)>,
    Query(page): Query<ThreadPage>,
) -> Reply {
    Ok(Json(
        store::thread_messages(call.mail(&g).await?, id, page).await?,
    ))
}

async fn receipts(call: Call, Path((g, id)): Path<(String, Uuid)>) -> Reply {
    Ok(Json(
        store::message_receipts(call.mail(&g).await?, id).await?,
    ))
}

async fn receipt(
    call: Call,
    Path((g, id)): Path<(String, Uuid)>,
    Json(body): Json<Receipt>,
) -> Reply {
    Ok(Json(store::receipt(call.mail(&g).await?, id, body).await?))
}

async fn lease(call: Call, Path((g, id)): Path<(String, Uuid)>, Json(body): Json<Empty>) -> Reply {
    Ok(Json(store::lease(call.open(&g).await?, id, body).await?))
}

async fn question(
    call: Call,
    Path((g, id)): Path<(String, Uuid)>,
    Query(ticket): Query<Ticket>,
) -> Reply {
    Ok(Json(
        store::question(call.open(&g).await?, id, ticket).await?,
    ))
}

async fn process(
    call: Call,
    Path((g, id)): Path<(String, Uuid)>,
    Json(body): Json<Processing>,
) -> Reply {
    Ok(Json(store::process(call.open(&g).await?, id, body).await?))
}

async fn stop(call: Call, Path(g): Path<String>, Json(body): Json<Empty>) -> Reply {
    Ok(Json(store::stop(call.open(&g).await?, body).await?))
}
