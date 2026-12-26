//! Separate, opt-in data plane. A disabled process registers no /model route
//! at all, including for unauthenticated or malformed requests.

mod config;
mod provider;
mod stream;

use super::{App, Failure, ResponseResult, flow::Call, single_header};
use ant_application::{Error, Hash, identity::key_hash};
use ant_postgres::models::{
    self as store, Capture, Context, Dispatch, MOCK, Outcome, Selection, Ticket,
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, FromRequestParts, Path, Query},
    http::{StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use bytes::{Bytes, BytesMut};
use config::route;
use provider::{Decoder, MAX_JSON};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    sync::{Semaphore, SemaphorePermit, oneshot},
    time::Instant,
};
use uuid::Uuid;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/groups/{g}/models", get(settings).post(configure))
        .route("/groups/{g}/models/traces", get(traces))
        .route(
            "/groups/{g}/models/traces/{id}",
            get(trace).delete(delete_trace),
        )
}

pub(super) fn gateway() -> Router<App> {
    if route().is_none() {
        return Router::new();
    }
    Router::new()
        .route("/model/v1/chat/completions", post(chat))
        .layer(DefaultBodyLimit::max(32 * 1024))
}

async fn settings(call: Call, Path(g): Path<String>) -> ResponseResult<Json<Value>> {
    let mut data = store::settings(call.open(&g).await?, route().map(|r| r.pin)).await?;
    data["providers"] = config::providers();
    Ok(Json(data))
}

async fn configure(
    call: Call,
    Path(g): Path<String>,
    Json(input): Json<Selection>,
) -> ResponseResult<Json<Value>> {
    Ok(Json(
        store::configure(call.open(&g).await?, route().map(|r| r.pin), input).await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    after: Option<Uuid>,
}

async fn traces(
    call: Call,
    Path(g): Path<String>,
    Query(page): Query<Page>,
) -> ResponseResult<Json<Value>> {
    Ok(Json(store::list(call.open(&g).await?, page.after).await?))
}

async fn trace(call: Call, Path((g, id)): Path<(String, Uuid)>) -> ResponseResult<Json<Value>> {
    Ok(Json(
        store::detail(call.open(&g).await?, route().map(|r| r.pin), id).await?,
    ))
}

async fn delete_trace(
    call: Call,
    Path((g, id)): Path<(String, Uuid)>,
) -> ResponseResult<Json<Value>> {
    Ok(Json(store::delete(call.open(&g).await?, id).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Message {
    role: String,
    content: String,
}

fn default_limit() -> u16 {
    64
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chat {
    model: String,
    messages: [Message; 1],
    #[serde(default)]
    stream: bool,
    #[serde(default = "default_limit")]
    max_tokens: u16,
    capture: Option<Capture>,
    context: Option<Context>,
}

// No wait queue or connection reuse. A separate shared DB meter enforces
// request rate and budget across instances, including concurrent retries.
static SLOTS: Semaphore = Semaphore::const_new(2);

struct Admission {
    key: Hash,
    permit: SemaphorePermit<'static>,
}

impl FromRequestParts<App> for Admission {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, _: &App) -> ResponseResult<Self> {
        if parts.uri.query().is_some()
            || parts.uri.authority().is_some()
            || parts.headers.contains_key(header::PROXY_AUTHORIZATION)
            || parts.headers.contains_key("x-model-endpoint")
            || parts.headers.contains_key("x-upstream-url")
        {
            return Err(Error::Invalid.into());
        }
        // Limit admission before buffering a body or opening a DB connection.
        let key =
            key_hash(single_header(&parts.headers, "idempotency-key").ok_or(Error::Invalid)?)?;
        let permit = SLOTS.try_acquire().map_err(|_| Error::Limited)?;
        Ok(Self { key, permit })
    }
}

async fn chat(
    call: Call,
    admission: Admission,
    Json(input): Json<Chat>,
) -> ResponseResult<Response> {
    let mock = route().ok_or(Error::NotFound)?;
    let [message] = input.messages;
    if input.model != MOCK {
        return Err(Error::Forbidden.into());
    }
    if message.role != "user" {
        return Err(Error::Invalid.into());
    }
    let stream_permit = input
        .stream
        .then(|| stream::BODIES.try_acquire())
        .transpose()
        .map_err(|_| Error::Limited)?;
    let flow = call.bound().await?;
    let ticket = store::admit(
        flow,
        Dispatch {
            origin: mock.pin,
            key_hash: admission.key,
            message: &message.content,
            max_tokens: input.max_tokens,
            capture: input.capture,
            context: input.context.as_ref(),
        },
    )
    .await?;
    drop(input.context);

    // Only these approved fields are re-encoded. No client headers, capture
    // hint, asset IDs, Authorization, idempotency key or route input passes.
    let mut body = json!({
        "model":MOCK, "messages":[{"role":"user","content":message.content}],
        "stream":input.stream, "max_tokens":input.max_tokens,
    });
    if input.stream {
        body["stream_options"] = json!({"include_usage":true});
    }
    let mime = if input.stream {
        "text/event-stream"
    } else {
        "application/json"
    };
    let request = mock
        .client
        .post(mock.url.clone())
        .header(header::CONNECTION, "close")
        .header(header::ACCEPT, mime)
        .header(header::ACCEPT_ENCODING, "identity")
        .json(&body);
    let deadline = Instant::now() + config::TOTAL;
    let decoder = Decoder::new(call.request_id, message.content, deadline.into_std());
    let job = Job {
        call,
        ticket,
        deadline,
        decoder,
        _permit: admission.permit,
    };
    let (reply, result) = oneshot::channel();
    tokio::spawn(job.run(request, mime, stream_permit, reply));
    result.await.map_err(|_| Error::Unavailable)?
}

fn transport_error(error: reqwest::Error) -> Outcome {
    if error.is_timeout() {
        Outcome::Timeout
    } else {
        Outcome::Failed
    }
}

async fn live(call: &Call, ticket: &Ticket) -> Result<(), Outcome> {
    let flow = call.bound().await.map_err(|_| Outcome::Interrupted)?;
    store::checkpoint(flow, ticket)
        .await
        .map_err(|_| Outcome::Interrupted)
}

async fn send(
    request: reqwest::RequestBuilder,
    mime: &str,
    call: &Call,
    ticket: &Ticket,
) -> Result<reqwest::Response, Outcome> {
    // A grant may have been revoked while the dispatcher was being scheduled.
    live(call, ticket).await?;
    let upstream = request.send().await.map_err(transport_error)?;
    if upstream.status() == StatusCode::TOO_MANY_REQUESTS {
        return Err(Outcome::Limited);
    }
    let media = single_header(upstream.headers(), "content-type").and_then(|s| s.split(';').next());
    if upstream.status() != StatusCode::OK
        || !media.is_some_and(|s| s.trim().eq_ignore_ascii_case(mime))
        || upstream.headers().contains_key(header::CONTENT_ENCODING)
    {
        return Err(Outcome::Failed);
    }
    Ok(upstream)
}

async fn single(
    mut response: reqwest::Response,
    decoder: &mut Decoder,
    ticket: &Ticket,
) -> Result<Value, Outcome> {
    if response
        .content_length()
        .is_some_and(|n| n > MAX_JSON as u64)
    {
        return Err(Outcome::Failed);
    }
    let mut body = BytesMut::new();
    while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
        if body.len() + chunk.len() > MAX_JSON {
            return Err(Outcome::Failed);
        }
        body.extend_from_slice(&chunk);
    }
    decoder
        .decode(ticket, &body, false)
        .map_err(|_| Outcome::Failed)
}

fn upstream_error(id: Uuid, end: Outcome) -> ResponseResult<Response> {
    let (status, code) = match end {
        Outcome::Limited => return Err(Error::Limited.into()),
        Outcome::Timeout => (StatusCode::GATEWAY_TIMEOUT, "upstream_timeout"),
        _ => (StatusCode::BAD_GATEWAY, "upstream_failure"),
    };
    Ok((
        status,
        Json(json!({
            "code":code, "request_id":id, "retryable":false,
            "safe_message":"The model call did not complete. Do not replay it.",
        })),
    )
        .into_response())
}

struct Job {
    call: Call,
    ticket: Ticket,
    deadline: Instant,
    decoder: Decoder,
    _permit: SemaphorePermit<'static>,
}

impl Job {
    async fn settle(self, outcome: Outcome) -> ResponseResult<()> {
        store::settle(
            self.call.bound().await?,
            self.ticket,
            outcome,
            self.decoder.usage.as_ref(),
        )
        .await?;
        Ok(())
    }

    // A dropped handler cancels the request even before upstream headers.
    // After HTTP 200 the body owns the cancellation signal. In both cases
    // drop the upstream before starting the short settlement transaction.
    async fn run(
        mut self,
        request: reqwest::RequestBuilder,
        mime: &'static str,
        stream_permit: Option<SemaphorePermit<'static>>,
        mut reply: oneshot::Sender<ResponseResult<Response>>,
    ) {
        let upstream = tokio::select! {
            biased;
            _ = reply.closed() => Err(Outcome::Cancelled),
            result = send(request, mime, &self.call, &self.ticket) => result,
        };
        let result = match (upstream, stream_permit) {
            (Ok(response), Some(permit)) => {
                let (sink, client) = stream::Sink::open(permit);
                if reply.send(Ok(client)).is_err() {
                    drop(response);
                    let _ = self.settle(Outcome::Cancelled).await;
                    return;
                }
                let end = stream::transfer(
                    &self.call,
                    &self.ticket,
                    response,
                    &sink,
                    &mut self.decoder,
                    self.deadline,
                )
                .await;
                if end != Outcome::Completed {
                    drop(sink);
                    let _ = self.settle(end).await;
                } else if self.settle(end).await.is_ok() {
                    let _ = sink.send(Bytes::from_static(b"data: [DONE]\n\n")).await;
                }
                return;
            }
            (Ok(response), None) => tokio::select! {
                biased;
                _ = reply.closed() => Err(Outcome::Cancelled),
                result = single(response, &mut self.decoder, &self.ticket) => result,
            },
            (Err(end), _) => Err(end),
        };
        let id = self.call.request_id;
        let outcome = result.as_ref().map_or_else(|e| *e, |_| Outcome::Completed);
        let settled = self.settle(outcome).await;
        let _ = reply.send(settled.and_then(|()| match result {
            Ok(value) => Ok(Json(value).into_response()),
            Err(end) => upstream_error(id, end),
        }));
    }
}
