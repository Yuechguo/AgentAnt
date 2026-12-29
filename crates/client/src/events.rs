use std::{
    num::NonZeroU64,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use bytes::{Buf, Bytes};
use reqwest::{Method, Response, StatusCode, header};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Client, Error, Result};

#[derive(Debug, Deserialize, Serialize)]
pub enum EventType {
    #[serde(rename = "inbox.updated")]
    InboxUpdated,
    #[serde(rename = "item.claimed")]
    ItemClaimed,
}

/// Notifications are hints. Never expose arbitrary SSE fields or message text.
#[derive(Debug, Deserialize, Serialize)]
pub struct Event {
    pub event_id: Uuid,
    #[serde(rename = "type")]
    pub kind: EventType,
    #[serde(deserialize_with = "schema_v1")]
    pub schema_version: u32,
    pub position: NonZeroU64,
}

fn schema_v1<'de, D: serde::Deserializer<'de>>(de: D) -> std::result::Result<u32, D::Error> {
    match u32::deserialize(de)? {
        1 => Ok(1),
        _ => Err(serde::de::Error::custom("unsupported event schema")),
    }
}

/// A single subscription. Drop to cancel; resume with the last processed event ID.
pub struct Events {
    response: Response,
    pending: Bytes,
    decoder: Decoder,
    expires_at: Option<u64>,
}

impl Client {
    pub async fn watch(&self, last_event_id: Option<Uuid>) -> Result<Events> {
        let mut request = self
            .request(Method::GET, &["events"])?
            .header(header::ACCEPT, "text/event-stream");
        if let Some(id) = last_event_id {
            request = request.header("Last-Event-ID", id.to_string());
        }
        let response = self.checked(request, StatusCode::OK).await?;
        let mime = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next());
        if !mime.is_some_and(|m| m.trim().eq_ignore_ascii_case("text/event-stream")) {
            return Err(Error::Protocol);
        }
        Ok(Events {
            response,
            pending: Bytes::new(),
            decoder: Decoder::default(),
            expires_at: self.temporary().map(|me| me.expires_at),
        })
    }
}

impl Events {
    /// Read only on demand, with no unbounded queue or background reconnect.
    pub async fn next_event(&mut self) -> Result<Event> {
        if let Some(end) = self.expires_at {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| Error::Protocol)?;
            let left = Duration::from_secs(end)
                .checked_sub(now)
                .ok_or(Error::Authentication)?;
            return tokio::time::timeout(left, self.read_event())
                .await
                .map_err(|_| Error::Authentication)?;
        }
        self.read_event().await
    }

    async fn read_event(&mut self) -> Result<Event> {
        loop {
            while self.pending.has_remaining() {
                if let Some(event) = self.decoder.push(self.pending.get_u8())? {
                    return Ok(event);
                }
            }
            self.pending = self.response.chunk().await?.ok_or(Error::Transport)?;
        }
    }
}

#[derive(Default)]
pub(crate) struct Decoder {
    frame: Vec<u8>,
    after_cr: bool,
    stopped: bool,
}

impl Decoder {
    // A read can split a UTF-8 code point, a line ending, or contain many frames.
    pub(crate) fn push(&mut self, byte: u8) -> Result<Option<Event>> {
        if self.stopped || self.frame.len() >= 64 * 1024 {
            return Err(Error::ResyncRequired);
        }
        if std::mem::replace(&mut self.after_cr, byte == b'\r') && byte == b'\n' {
            return Ok(None);
        }
        let byte = if byte == b'\r' { b'\n' } else { byte };
        if byte == b'\n' && (self.frame.is_empty() || self.frame.ends_with(b"\n")) {
            let result = parse(&self.frame);
            self.frame.clear();
            self.stopped = result.is_err();
            return result;
        }
        self.frame.push(byte);
        Ok(None)
    }
}

fn parse(frame: &[u8]) -> Result<Option<Event>> {
    let text = std::str::from_utf8(frame).map_err(|_| Error::ResyncRequired)?;
    let mut id = None;
    let mut data = String::new();
    for line in text.lines() {
        let (name, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match name {
            // After HTTP 200 the server cannot send a 410. Its terminal
            // control frame carries no event and must not advance a cursor.
            "" if value == "resync_required" => return Err(Error::ResyncRequired),
            "id" => id = Some(value),
            "data" => {
                data.push_str(value);
                data.push('\n');
            }
            _ => {}
        }
    }
    if data.is_empty() && id.is_none() {
        return Ok(None); // heartbeat or comment
    }
    let event: Event = serde_json::from_str(&data).map_err(|_| Error::ResyncRequired)?;
    if id.and_then(|s| s.parse::<Uuid>().ok()) != Some(event.event_id) {
        return Err(Error::ResyncRequired);
    }
    Ok(Some(event))
}
