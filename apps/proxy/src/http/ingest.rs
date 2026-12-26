//! No collaboration paths or console assets are mounted on this listener.
use super::{Auth, Failure, ResponseResult, single_header};
use ant_application::{Error, Hash, SessionKey, identity::key_hash};
use ant_postgres::{
    Database,
    ingest::{BatchInput, Change, Complete, FailureReport, Manifest, Renew, Site},
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, FromRequestParts, Path, Request},
    http::{Method, StatusCode, request::Parts},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::Value;
use tokio::sync::Semaphore;
use uuid::Uuid;

async fn limit(request: Request, next: Next) -> ResponseResult<Response> {
    // Bound request buffers even for a peer that never finishes its body.
    // Leave database capacity for the publisher and cleanup loop.
    static REQUESTS: Semaphore = Semaphore::const_new(4);
    let _permit = REQUESTS.try_acquire().map_err(|_| Error::Limited)?;
    Ok(next.run(request).await)
}

pub(super) fn routes() -> Router<Database> {
    Router::new()
        .route("/ingest/v1/capabilities", get(capabilities))
        .route("/ingest/v1/tracked", get(tracked))
        .route("/ingest/v1/changes", post(propose))
        .route("/ingest/v1/previews/claim", post(claim_preview))
        .route("/ingest/v1/previews/{preview}/manifest", post(submit))
        .route("/ingest/v1/runs/claim", post(claim_run))
        .route("/ingest/v1/runs/{run}", get(progress))
        .route("/ingest/v1/runs/{run}/batches", post(upload))
        .route("/ingest/v1/runs/{run}/renew", post(renew))
        .route("/ingest/v1/runs/{run}/complete", post(complete))
        .route("/ingest/v1/runs/{run}/fail", post(fail))
        .layer(DefaultBodyLimit::max(360 * 1024))
        .layer(middleware::from_fn(limit))
        .fallback(async || Failure(Error::NotFound))
}

struct Work {
    db: Database,
    token: SessionKey,
    key: Option<Hash>,
}

impl Work {
    // Enter the transaction only after Axum has decoded the complete body.
    // A slow upload cannot hold a source lock against revocation.
    async fn open(self) -> ResponseResult<Site> {
        Ok(self.db.site(&self.token, self.key, false).await?)
    }
}

impl FromRequestParts<Database> for Work {
    type Rejection = Failure;
    async fn from_request_parts(parts: &mut Parts, db: &Database) -> ResponseResult<Self> {
        let Auth(token) = Auth::from_request_parts(parts, db).await?;
        let key = if parts.method == Method::POST {
            Some(key_hash(
                single_header(&parts.headers, "idempotency-key").ok_or(Error::Invalid)?,
            )?)
        } else {
            None
        };
        Ok(Self {
            db: db.clone(),
            token,
            key,
        })
    }
}

fn poll(result: Option<Value>) -> Response {
    match result {
        Some(value) => Json(value).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    }
}

async fn capabilities(site: Work) -> ResponseResult<Json<Value>> {
    Ok(Json(site.open().await?.capabilities().await?))
}

async fn tracked(site: Work) -> ResponseResult<Json<Value>> {
    Ok(Json(site.open().await?.tracked().await?))
}

async fn propose(site: Work, Json(input): Json<Change>) -> ResponseResult<Json<Value>> {
    let tx = site.db.site(&site.token, site.key, true).await?;
    Ok(Json(tx.propose(input).await?))
}

async fn claim_preview(site: Work) -> ResponseResult<Response> {
    Ok(poll(site.open().await?.claim_preview().await?))
}

async fn submit(
    site: Work,
    Path(id): Path<Uuid>,
    Json(input): Json<Manifest>,
) -> ResponseResult<StatusCode> {
    site.open().await?.manifest(id, input).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn claim_run(site: Work) -> ResponseResult<Response> {
    Ok(poll(site.open().await?.claim_run().await?))
}

async fn progress(site: Work, Path(id): Path<Uuid>) -> ResponseResult<Json<Value>> {
    Ok(Json(site.open().await?.progress(id).await?))
}

async fn renew(
    site: Work,
    Path(id): Path<Uuid>,
    Json(input): Json<Renew>,
) -> ResponseResult<Json<Value>> {
    Ok(Json(site.open().await?.renew(id, input).await?))
}

async fn upload(
    site: Work,
    Path(id): Path<Uuid>,
    Json(input): Json<BatchInput>,
) -> ResponseResult<Json<Value>> {
    Ok(Json(site.open().await?.batch(id, input).await?))
}

async fn complete(
    site: Work,
    Path(id): Path<Uuid>,
    Json(input): Json<Complete>,
) -> ResponseResult<StatusCode> {
    site.open().await?.complete(id, input).await?;
    Ok(StatusCode::ACCEPTED)
}

async fn fail(
    site: Work,
    Path(id): Path<Uuid>,
    Json(input): Json<FailureReport>,
) -> ResponseResult<StatusCode> {
    site.open().await?.fail(id, input).await?;
    Ok(StatusCode::NO_CONTENT)
}
