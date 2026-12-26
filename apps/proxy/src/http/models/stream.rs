use super::{
    Call, live,
    provider::{Decoder, MAX_FRAME},
    transport_error,
};
use ant_postgres::models::{Outcome, Ticket};
use axum::{
    body::Body,
    http::header,
    response::{IntoResponse, Response},
};
use bytes::{Bytes, BytesMut};
use std::{convert::Infallible, sync::Arc, time::Duration};
use tokio::{
    sync::{Notify, Semaphore, SemaphorePermit, watch},
    time::{Instant, interval_at, timeout, timeout_at},
};

const STALL: Duration = Duration::from_millis(500);
const RECHECK: Duration = Duration::from_millis(200);
const MAX_RESPONSE: usize = 8 * 1024 * 1024;
const MAX_EVENTS: usize = 8192;

// A downstream HTTP transport may stop polling after the upstream job is
// already gone. Cap these bodies separately from the two live upstream jobs.
pub(super) static BODIES: Semaphore = Semaphore::const_new(4);

// One credit. The producer cannot read another frame until the transport
// polls again. A watch slot (instead of an unbounded stream or a send-only
// queue) also lets the producer erase a pending frame on stall/revocation.
pub(super) struct Sink {
    slot: watch::Sender<Option<Bytes>>,
    ready: Arc<Notify>,
}

impl Sink {
    pub fn open(permit: SemaphorePermit<'static>) -> (Self, Response) {
        let (slot, mut receiver) = watch::channel::<Option<Bytes>>(None);
        let ready = Arc::new(Notify::new());
        let credit = ready.clone();
        let stream = async_stream::stream! {
            let _permit = permit;
            while receiver.changed().await.is_ok() {
                let value = receiver.borrow_and_update().clone();
                let Some(frame) = value else { return };
                yield Ok::<_, Infallible>(frame);
                credit.notify_one();
            }
        };
        let response = (
            [
                (header::CONTENT_TYPE, "text/event-stream"),
                (header::CONNECTION, "close"),
            ],
            Body::from_stream(stream),
        )
            .into_response();
        (Self { slot, ready }, response)
    }

    pub async fn send(&self, frame: Bytes) -> Result<(), Outcome> {
        if frame.len() > MAX_FRAME {
            return Err(Outcome::Failed);
        }
        self.slot
            .send(Some(frame))
            .map_err(|_| Outcome::Cancelled)?;
        timeout(STALL, self.ready.notified())
            .await
            .map_err(|_| Outcome::Cancelled)
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        self.slot.send_replace(None);
    }
}

// OpenAI mock subset: one data field per SSE event, LF or CRLF. Fragments
// may break anywhere, including inside a UTF-8 character. Reject malformed
// framing rather than forwarding a partial line or untrusted control fields.
#[derive(Default)]
struct Frames {
    line: BytesMut,
    pending: Option<Bytes>,
    count: usize,
}

impl Frames {
    fn next(&mut self, chunk: &mut Bytes) -> Result<Option<Bytes>, Outcome> {
        while !chunk.is_empty() {
            let take = chunk
                .iter()
                .position(|b| *b == b'\n')
                .map_or(chunk.len(), |n| n + 1);
            if self.line.len() + take > MAX_FRAME {
                return Err(Outcome::Failed);
            }
            self.line.extend_from_slice(&chunk.split_to(take));
            if !self.line.ends_with(b"\n") {
                break;
            }
            let line = &self.line[..self.line.len() - 1];
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.is_empty() {
                self.line.clear();
                if let Some(data) = self.pending.take() {
                    self.count += 1;
                    if self.count > MAX_EVENTS {
                        return Err(Outcome::Failed);
                    }
                    return Ok(Some(data));
                }
                continue;
            }
            if !line.starts_with(b":") {
                let payload = line.strip_prefix(b"data:").ok_or(Outcome::Failed)?;
                if self.pending.is_some() {
                    return Err(Outcome::Failed);
                }
                self.pending = Some(Bytes::copy_from_slice(
                    payload.strip_prefix(b" ").unwrap_or(payload),
                ));
            }
            self.line.clear();
        }
        Ok(None)
    }
}

async fn pump(
    call: &Call,
    ticket: &Ticket,
    mut upstream: reqwest::Response,
    sink: &Sink,
    decoder: &mut Decoder,
) -> Result<(), Outcome> {
    let mut frames = Frames::default();
    let mut received = 0;
    let mut ticker = interval_at(Instant::now() + RECHECK, RECHECK);
    loop {
        let mut chunk = tokio::select! {
            _ = ticker.tick() => { live(call,ticket).await?; continue; }
            result = upstream.chunk() => result.map_err(transport_error)?.ok_or(Outcome::Interrupted)?,
        };
        received += chunk.len();
        if received > MAX_RESPONSE {
            return Err(Outcome::Failed);
        }
        while let Some(data) = frames.next(&mut chunk)? {
            if data == b"[DONE]"[..] {
                return if decoder.stopped {
                    Ok(())
                } else {
                    Err(Outcome::Interrupted)
                };
            }
            let content = decoder
                .decode(ticket, &data, true)
                .map_err(|_| Outcome::Failed)?;
            live(call, ticket).await?;
            sink.send(Bytes::from(format!("data: {content}\n\n")))
                .await?;
        }
    }
}

pub(super) async fn transfer(
    call: &Call,
    ticket: &Ticket,
    upstream: reqwest::Response,
    sink: &Sink,
    decoder: &mut Decoder,
    deadline: Instant,
) -> Outcome {
    tokio::select! {
        biased;
        _ = sink.slot.closed() => Outcome::Cancelled,
        result = timeout_at(deadline, pump(call,ticket,upstream,sink,decoder)) => match result {
            Ok(Ok(())) => Outcome::Completed,
            Ok(Err(end)) => end,
            Err(_) => Outcome::Timeout,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_can_split_at_every_byte_and_have_a_hard_limit() {
        let mut frames = Frames::default();
        let mut events = Vec::new();
        for &byte in ":ok\r\ndata: 中文\r\n\r\ndata: [DONE]\n\n".as_bytes() {
            if let Ok(Some(frame)) = frames.next(&mut Bytes::from(vec![byte])) {
                events.push(frame);
            }
        }
        assert_eq!(events, [Bytes::from("中文"), Bytes::from("[DONE]")]);
        assert!(
            frames
                .next(&mut Bytes::from(vec![b'x'; MAX_FRAME + 1]))
                .is_err()
        );
        assert!(
            Frames::default()
                .next(&mut Bytes::from("data: x\ndata: y\n\n"))
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_never_polled_receiver_keeps_no_pending_frame_after_shutdown() {
        let (sink, response) = Sink::open(BODIES.try_acquire().unwrap());
        let observer = sink.slot.subscribe();
        assert!(matches!(
            sink.send(Bytes::from("fixture")).await,
            Err(Outcome::Cancelled)
        ));
        drop(sink);
        assert!(observer.borrow().is_none());
        drop(response);
    }
}
