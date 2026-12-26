//! Proxy-backed antbell. A session-local Unix datagram socket carries only
//! "bye"; no payloads, credentials or event logs are written to disk.

use std::{
    collections::HashSet,
    fs, io,
    os::unix::{fs::FileTypeExt, net::UnixDatagram as Control},
    path::{Path, PathBuf},
    time::Duration,
};

use ant_client::{Error, MessageType, Resource};
use clap::Subcommand;
use serde_json::json;
use tokio::{
    net::UnixDatagram,
    signal::unix::{SignalKind, signal},
    time::sleep,
};
use uuid::Uuid;

use crate::{
    CliResult, emit,
    identity::{Bound, Context},
    mail::Direct,
    store::Store,
};

#[derive(Subcommand)]
pub enum Bell {
    /// Wait for hints, not messages. Reconnect with the last emitted SSE ID.
    Wait {
        #[arg(long)]
        once: bool,
        #[arg(long)]
        last_event_id: Option<Uuid>,
        /// Poll pending instead of subscribing. Never acknowledge or execute anything.
        #[arg(long, conflicts_with = "last_event_id")]
        poll: bool,
    },
    /// Manually send one informational letter, via the shared mailbox.
    Send(Direct),
    /// Verify this session and check whether a local listener is running.
    Who {
        /// Check this Agent's actual receipt timestamp for one specific message.
        #[arg(long)]
        message: Option<Uuid>,
    },
    /// Stop this local listener without revoking the login or session.
    Bye,
}

struct Listener(PathBuf);

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn control(path: &Path) -> io::Result<Option<Control>> {
    let socket = Control::unbound()?;
    socket.set_nonblocking(true)?;
    match socket.connect(path) {
        Ok(()) => Ok(Some(socket)),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

impl Bell {
    pub async fn run(self, ctx: &Context) -> CliResult<u8> {
        let scope = ctx.bound(None).await?;
        if scope.proof.is_some() {
            return Err(Error::InvalidInput("bell does not accept Owner proof").into());
        }
        let live = scope.verify().await?;
        if let Self::Send(mail) = self {
            return mail.send(&scope, MessageType::Info).await;
        }
        let (guard, path) = Store::open(&scope.client, true)?.bell_socket(live.session_id)?;
        let active = control(&path).map_err(|_| Error::Transport)?;
        match self {
            Self::Who { message } => {
                drop(guard);
                let mut status = json!({"registered":true,"agent_id":live.agent_id,
                    "group_id":live.group_id,"listening":active.is_some(),
                    "last_received_at":null,"mode":"notify_only"});
                if let Some(id) = message {
                    // Sending a letter may entitle us to see peer receipts, but
                    // their timestamps say nothing about our own listener.
                    let page = scope
                        .client
                        .read(&scope.group, Resource::Receipts(&id.to_string()), None)
                        .await?;
                    let row = page["receipts"]
                        .as_array()
                        .ok_or(Error::Protocol)?
                        .iter()
                        .find(|r| r["agent_id"] == live.agent_id)
                        .ok_or(Error::Http {
                            status: 404,
                            detail: None,
                        })?;
                    status["message_id"] = json!(id);
                    status["last_received_at"] = json!(row["received_at"].as_u64());
                }
                Ok(emit(&status))
            }
            Self::Bye => {
                if let Some(socket) = &active {
                    socket.send(b"bye").map_err(|_| Error::Transport)?;
                }
                Ok(emit(
                    &json!({"status":if active.is_some() {"stopping"} else {"not_listening"}}),
                ))
            }
            Self::Wait {
                once,
                last_event_id,
                poll,
            } => {
                if active.is_some() {
                    return Err(
                        Error::InvalidInput("this session already has a local listener").into(),
                    );
                }
                if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_socket()) {
                    fs::remove_file(&path)?; // a disconnected socket left by a killed listener
                }
                let socket = UnixDatagram::bind(&path).map_err(|_| Error::Transport)?;
                let _listener = Listener(path);
                drop(guard);
                let mut terminate =
                    signal(SignalKind::terminate()).map_err(|_| Error::Transport)?;
                tokio::select! {
                    result = listen(&scope, last_event_id, once, poll) => result,
                    result = stopped(&socket) => { result.map_err(|_| Error::Transport)?; Ok(0) },
                    _ = tokio::signal::ctrl_c() => Ok(0),
                    _ = terminate.recv() => Ok(0),
                }
            }
            Self::Send(_) => unreachable!(),
        }
    }
}

async fn stopped(socket: &UnixDatagram) -> io::Result<()> {
    let mut buf = [0u8; 4];
    loop {
        let len = socket.recv(&mut buf).await?;
        if &buf[..len] == b"bye" {
            return Ok(());
        }
    }
}

async fn pause(millis: u64) {
    let jitter = u64::from(Uuid::new_v4().as_bytes()[0]);
    sleep(Duration::from_millis(millis + jitter)).await;
}

async fn listen(s: &Bound, mut last: Option<Uuid>, once: bool, poll: bool) -> CliResult<u8> {
    if !poll {
        let mut failures = 0;
        loop {
            let result: ant_client::Result<u8> = async {
                s.client.capabilities().await?.require("events")?;
                let mut stream = s.client.watch(last).await?;
                loop {
                    let event = stream.next_event().await?;
                    if Some(event.event_id) == last {
                        continue;
                    }
                    let status = emit(&event);
                    if once || status != 0 {
                        return Ok(status);
                    }
                    last = Some(event.event_id);
                    failures = 0;
                }
            }
            .await;
            match result {
                Ok(status) => return Ok(status),
                Err(
                    Error::Transport
                    | Error::Timeout
                    | Error::Http {
                        status: 429 | 503, ..
                    },
                ) if failures < 3 => {
                    pause(1000 << failures).await;
                    failures += 1;
                }
                Err(Error::Transport | Error::Timeout | Error::Unsupported("events")) => break,
                // Unknown schema, invalid cursor or lost authority: stop, no silent skip.
                Err(e) => return Err(e.into()),
            }
        }
    }
    let mut seen = HashSet::new();
    loop {
        let current = pending_ids(s).await?;
        if current.difference(&seen).next().is_some() {
            let status = emit(&json!({"schema_version":1,"type":"inbox.pending","mode":"poll"}));
            if once || status != 0 {
                return Ok(status);
            }
        }
        seen = current;
        pause(2500).await;
    }
}

async fn pending_ids(s: &Bound) -> ant_client::Result<HashSet<Uuid>> {
    let mut ids = HashSet::new();
    let mut after = None;
    for _ in 0..100 {
        let page = if after.is_some() {
            s.client.inbox_page(&s.group, after, None, true).await?
        } else {
            s.client.wait_pending(&s.group).await?
        };
        ids.extend(page.deliveries.into_iter().map(|d| d.delivery_id));
        after = page.next_cursor;
        if after.is_none() {
            return Ok(ids);
        }
    }
    Err(Error::ResyncRequired)
}
