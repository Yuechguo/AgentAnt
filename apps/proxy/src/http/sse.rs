//! Local subscriptions only. The database, not this queue, owns the replay log.

use super::{App, Auth, ResponseResult, single_header};
use ant_application::reads::{Hint, Queries};
use ant_application::{Error, Result, SessionKey};
use axum::extract::{ConnectInfo, State, connect_info::Connected};
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::serve::IncomingStream;
use std::convert::Infallible;
use std::net::{Shutdown, TcpStream};
use std::os::fd::AsFd;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

const MAX_STREAMS: usize = 128;
const MAX_HINTS: usize = 128;
const MAX_BYTES: usize = 256 * 1024;
const PAGE_BUDGET: usize = MAX_HINTS / 2;
const RECONCILE: Duration = Duration::from_secs(2);
const STALL: Duration = Duration::from_secs(1);

/// A blocked transport may never poll its response body again. A shutdown
/// handle lets the producer release that connection even in this case.
#[derive(Clone)]
pub(crate) struct StreamSocket(Option<Arc<TcpStream>>);

impl Connected<IncomingStream<'_, TcpListener>> for StreamSocket {
    fn connect_info(stream: IncomingStream<'_, TcpListener>) -> Self {
        let fd = stream.io().as_fd().try_clone_to_owned();
        Self(fd.ok().map(|fd| Arc::new(TcpStream::from(fd))))
    }
}

#[derive(Clone)]
pub(super) struct Subscriptions {
    wakeups: watch::Receiver<()>,
    drain: watch::Receiver<bool>,
    connections: Arc<Semaphore>,
    reads: Arc<Semaphore>,
}

impl Subscriptions {
    pub(super) fn new(wakeups: watch::Receiver<()>, drain: watch::Receiver<bool>) -> Self {
        Self {
            wakeups,
            drain,
            connections: Arc::new(Semaphore::new(MAX_STREAMS)),
            // One LISTEN + at most three short reads from the eight-slot pool.
            reads: Arc::new(Semaphore::new(3)),
        }
    }
}

type Frame = (Event, OwnedSemaphorePermit);

struct Queue {
    frames: mpsc::Sender<Frame>,
    bytes: Arc<Semaphore>,
}

impl Queue {
    fn new() -> (Self, mpsc::Receiver<Frame>) {
        let (frames, receiver) = mpsc::channel(MAX_HINTS);
        let bytes = Arc::new(Semaphore::new(MAX_BYTES));
        (Self { frames, bytes }, receiver)
    }

    fn push(&self, id: Uuid, json: &str) -> Result<()> {
        let id = id.to_string();
        // Compact JSON contains no literal line breaks. Charge the whole SSE
        // frame, including the id line, data prefix and final empty line.
        let size = "id: \ndata: \n\n".len() + id.len() + json.len();
        let credit = self
            .bytes
            .clone()
            .try_acquire_many_owned(size.try_into().map_err(|_| Error::BadCursor)?)
            .map_err(|_| Error::BadCursor)?;
        let event = Event::default().id(id).data(json);
        self.frames
            .try_send((event, credit))
            .map_err(|_| Error::BadCursor)
    }
}

enum End {
    Drained,
    Resync,
    Closed,
}

struct Reader {
    app: App,
    session: SessionKey,
    after: Option<Uuid>,
}

impl Reader {
    async fn page(&self) -> Result<Vec<Hint>> {
        let _permit = self
            .app
            .streams
            .reads
            .acquire()
            .await
            .map_err(|_| Error::Unavailable)?;
        let page = self.app.db.events(&self.session, self.after).await?;
        if page.len() > PAGE_BUDGET
            || page.iter().any(|hint| {
                hint.schema_version != 1
                    || !matches!(hint.kind.as_str(), "inbox.updated" | "item.claimed")
            })
        {
            // Never advance past an event this version cannot represent.
            return Err(Error::BadCursor);
        }
        Ok(page)
    }

    async fn feed(mut self, mut page: Vec<Hint>, queue: &Queue) -> End {
        let mut draining = false;
        loop {
            if page.is_empty() {
                if draining {
                    return End::Drained;
                }
                // Wake even if the worker, LISTEN or the local sender is down.
                // A drain runs a final authorized catch-up before closing.
                tokio::select! {
                    biased;
                    _ = self.app.streams.drain.changed() => draining = true,
                    Ok(()) = self.app.streams.wakeups.changed() => (),
                    _ = sleep(RECONCILE) => (),
                }
            } else {
                for hint in page {
                    let Ok(json) = serde_json::to_string(&hint) else {
                        return End::Resync;
                    };
                    if queue.push(hint.event_id, &json).is_err() {
                        return End::Resync;
                    }
                    self.after = Some(hint.event_id);
                }
                // One producer: once a page fits, only the consumer can change
                // capacity (upwards). Never hold a DB connection while waiting.
                let space = queue.frames.reserve_many(PAGE_BUDGET);
                if !matches!(timeout(STALL, space).await, Ok(Ok(_))) {
                    eprintln!("SSE buffer stalled; reconnect to replay");
                    return End::Resync;
                }
            }
            page = match self.page().await {
                Ok(page) => page,
                Err(Error::BadCursor) => return End::Resync,
                Err(_) => return End::Closed,
            };
        }
    }
}

pub(super) async fn events(
    State(app): State<App>,
    Auth(session): Auth,
    ConnectInfo(socket): ConnectInfo<StreamSocket>,
    headers: HeaderMap,
) -> ResponseResult<Response> {
    let after = if headers.contains_key("last-event-id") {
        let value = single_header(&headers, "last-event-id").ok_or(Error::BadCursor)?;
        Some(Uuid::parse_str(value).map_err(|_| Error::BadCursor)?)
    } else {
        None
    };
    let socket = socket.0.ok_or(Error::Unavailable)?;
    let permit = app
        .streams
        .connections
        .clone()
        .try_acquire_owned()
        .map_err(|_| Error::Unavailable)?;
    if *app.streams.drain.borrow() {
        return Err(Error::Unavailable.into());
    }
    // Subscribe before the snapshot; reject an invalid scope or stale cursor
    // before sending HTTP 200. Every further page also reauthorizes the reader.
    let mut reader = Reader {
        app,
        session,
        after,
    };
    reader.app.streams.wakeups.borrow_and_update();
    let page = reader.page().await?;
    if *reader.app.streams.drain.borrow() {
        return Err(Error::Unavailable.into());
    }
    let (queue, mut frames) = Queue::new();
    let (finish, mut finished) = oneshot::channel();
    tokio::spawn(async move {
        let end = tokio::select! {
            biased;
            _ = queue.frames.closed() => return,
            end = reader.feed(page, &queue) => end,
        };
        // Control is out of band: even a full queue cannot swallow the stop.
        let _ = finish.send(end);
        if timeout(STALL, queue.frames.closed()).await.is_err() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    });
    let stream = async_stream::stream! {
        let _permit = permit;
        let end = loop {
            tokio::select! {
                biased;
                reason = &mut finished => break reason,
                Some((event, credit)) = frames.recv() => {
                    drop(credit);
                    yield Ok::<_, Infallible>(event);
                }
            }
        };
        let reason = match end {
            Ok(End::Drained) => {
                while let Ok((event, _)) = frames.try_recv() {
                    yield Ok(event);
                }
                "draining"
            }
            Ok(End::Resync) => "resync_required",
            Ok(End::Closed) | Err(_) => return,
        };
        // No data or id: never advance Last-Event-ID for a control frame.
        let jitter = u64::from(Uuid::new_v4().as_bytes()[0]) * 4;
        yield Ok(Event::default().comment(reason).retry(Duration::from_millis(500 + jitter)));
    };
    Ok(Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_queue_limits_include_framing_and_release_on_consumption() {
        let (queue, mut frames) = Queue::new();
        let id = Uuid::new_v4();
        for _ in 0..128 {
            queue.push(id, "{}").unwrap();
        }
        assert!(queue.push(id, "{}").is_err());
        while frames.try_recv().is_ok() {}
        let overhead = format!("id: {id}\ndata: \n\n").len();
        let full = "x".repeat(256 * 1024 - overhead);
        queue.push(id, &full).unwrap();
        assert_eq!(queue.bytes.available_permits(), 0);
        assert!(queue.push(id, "{}").is_err());
        drop(frames.try_recv().unwrap());
        assert!(queue.push(id, &(full + "x")).is_err());
        queue.push(id, "{}").unwrap();
    }
}
