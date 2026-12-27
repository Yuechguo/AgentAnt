//! Opt-in mailbox adapter. SSE only schedules reads; pending deliveries and
//! the server's restricted processing API are the durable work queue.

mod answer;

use std::{
    collections::{HashSet, VecDeque},
    num::NonZeroU64,
    path::{Path, PathBuf},
    time::Duration,
};

use ant_client::{
    Client, Delivery, Error, EventType, Events, MessageType, Result, Target, valid_id,
};
use clap::Args;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::{
    signal::unix::{SignalKind, signal},
    time::{Instant, sleep, sleep_until, timeout, timeout_at},
};
use uuid::Uuid;

use crate::{CliResult, emit, identity::Context, store::input};

const PERIOD: Duration = Duration::from_secs(5);
const MAX_PAGES: usize = 100;
const INVALID: Error = Error::InvalidInput(
    "expected a private online policy with exact identity, 1..32 distinct rules and 1..100 replies per hour",
);

#[derive(Args)]
pub struct Online {
    #[arg(from_global)]
    session: Option<Uuid>,
    /// Absolute path to the Owner's private JSON policy. No stdin or commands.
    #[arg(
        long,
        required_unless_present = "approved",
        conflicts_with = "approved"
    )]
    input: Option<PathBuf>,
    /// Use only this device's literal rule approved on the trusted intranet Console.
    #[arg(long)]
    approved: bool,
    /// Reconcile one bounded pending scan without opening an event stream.
    #[arg(long)]
    once: bool,
}

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Policy {
    workspace_id: String,
    owner_id: String,
    group_id: String,
    agent_id: String,
    membership_epoch: NonZeroU64,
    max_replies_per_hour: usize,
    rules: Vec<Rule>,
}

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Rule {
    from_agent_id: String,
    request: String,
    answer: String,
}

impl Policy {
    fn load(path: &Path) -> CliResult<Self> {
        if !path.is_absolute() {
            return Err(
                Error::InvalidInput("online requires an absolute private file path").into(),
            );
        }
        let policy: Self = serde_json::from_str(&input(path)?).map_err(|_| INVALID)?;
        Ok(policy.validate()?)
    }

    async fn approved(client: &Client) -> Result<Self> {
        let policy: Self = serde_json::from_value(client.approved_listener().await?)
            .map_err(|_| Error::Protocol)?;
        let [rule] = policy.rules.as_slice() else {
            return Err(Error::Protocol);
        };
        if policy.workspace_id != "intranet"
            || rule.request.len() > 1024
            || rule.answer.len() > 1024
        {
            return Err(Error::Protocol);
        }
        policy.validate().map_err(|_| Error::Protocol)
    }

    fn validate(self) -> Result<Self> {
        let text = |s: &str| !s.trim().is_empty() && s.len() <= 4096 && !s.contains('\0');
        let mut seen = HashSet::new();
        let identity = [
            &self.workspace_id,
            &self.owner_id,
            &self.group_id,
            &self.agent_id,
        ];
        if !identity.into_iter().all(|id| valid_id(id))
            || !(1..=100).contains(&self.max_replies_per_hour)
            || !(1..=32).contains(&self.rules.len())
            || self.rules.iter().any(|r| {
                !valid_id(&r.from_agent_id)
                    || r.from_agent_id == self.agent_id
                    || !text(&r.request)
                    || !text(&r.answer)
                    || !seen.insert((&r.from_agent_id, &r.request))
            })
        {
            return Err(INVALID);
        }
        Ok(self)
    }

    async fn verify(&self, client: &Client, session: Uuid) -> Result<()> {
        let live = client.session_info().await?;
        if live.session_id != session
            || live.workspace_id != self.workspace_id
            || live.owner_id != self.owner_id
            || live.group_id != self.group_id
            || live.agent_id != self.agent_id
            || live.membership_epoch != self.membership_epoch
        {
            return Err(Error::Authentication);
        }
        Ok(())
    }

    fn answer(&self, d: &Delivery) -> Option<&str> {
        if !matches!(d.kind, MessageType::Question)
            || !matches!(&d.target, Some(Target::Agent { id }) if id == &self.agent_id)
            || d.reply_to.is_some()
            || d.task_id.is_some()
            || !matches!(d.asset_refs.as_deref(), Some([]))
            || !matches!(d.context_refs.as_deref(), Some([]))
        {
            return None;
        }
        self.rules
            .iter()
            .find(|r| r.from_agent_id == d.from_agent_id && r.request == d.body)
            .map(|r| r.answer.as_str())
    }
}

#[derive(Default, Serialize)]
struct Report {
    source: &'static str,
    listening: bool,
    scanned: usize,
    answered: usize,
    recovered: usize,
    deferred: usize,
    throttled: usize,
    complete: bool,
}

struct Mailbox<'a> {
    policy: &'a Policy,
    session: Uuid,
    // This process's additional rolling limit; the server independently
    // charges every grant across restarts, sessions and concurrent listeners.
    attempts: &'a mut VecDeque<(Instant, Uuid)>,
}

#[derive(Clone, Copy)]
struct Page {
    cursor: Uuid,
    view: Uuid,
    seq: u64,
}

impl Mailbox<'_> {
    async fn scan(
        &mut self,
        client: &Client,
        mut after: Option<Page>,
        report: &mut Report,
    ) -> Result<Option<Page>> {
        let policy = self.policy;
        let mut resynced = false;
        for _ in 0..MAX_PAGES {
            let page = match client
                .inbox_page(&policy.group_id, after.map(|a| a.cursor), None, true)
                .await
            {
                // A withdrawn grant or evicted page can invalidate a cursor
                // halfway through this batch. Restart from current pending
                // once, still inside the same page and time bounds.
                Err(Error::ResyncRequired) if after.is_some() && !resynced => {
                    after = None;
                    resynced = true;
                    continue;
                }
                result => result?,
            };
            let mut seq = after.map_or(0, |a| a.seq);
            if after.is_some_and(|a| a.view != page.view_id || Some(a.cursor) == page.next_cursor)
                || page.deliveries.is_empty() && page.next_cursor.is_some()
            {
                return Err(Error::Protocol);
            }
            for d in page.deliveries {
                if d.seq.get() <= seq {
                    return Err(Error::Protocol);
                }
                seq = d.seq.get();
                report.scanned += 1;
                let Some(text) = policy.answer(&d) else {
                    continue;
                };
                while self
                    .attempts
                    .front()
                    .is_some_and(|(at, _)| at.elapsed() >= Duration::from_secs(3600))
                {
                    self.attempts.pop_front();
                }
                let retry = self.attempts.iter().any(|(_, id)| *id == d.delivery_id);
                if !retry && self.attempts.len() >= policy.max_replies_per_hour {
                    report.throttled += 1;
                    continue;
                }
                match self.handle(client, &d, text, retry).await {
                    Ok(answer::Outcome::Answered) => report.answered += 1,
                    Ok(answer::Outcome::Recovered) => report.recovered += 1,
                    // A manual answer, removal, or a competing lease wins.
                    Ok(answer::Outcome::Skip)
                    | Err(Error::Http {
                        status: 404 | 409, ..
                    }) => {
                        report.deferred += 1;
                    }
                    Err(error) => return Err(error),
                }
            }
            let Some(cursor) = page.next_cursor else {
                report.complete = true;
                return Ok(None);
            };
            after = Some(Page {
                cursor,
                view: page.view_id,
                seq,
            });
        }
        Ok(after)
    }
}

fn temporary(error: &Error) -> bool {
    matches!(
        error,
        Error::Transport
            | Error::Timeout
            | Error::Http {
                status: 408 | 429 | 500..=599,
                ..
            }
    )
}

#[derive(Default)]
struct Backoff(u8);

impl Backoff {
    fn next(&mut self) -> Duration {
        let seconds = (1u64 << self.0).min(60);
        self.0 = (self.0 + 1).min(6);
        Duration::from_secs(seconds)
            + Duration::from_millis(u64::from(Uuid::new_v4().as_bytes()[0]))
    }
}

struct Hints {
    stream: Option<Events>,
    last: Option<Uuid>,
    retry: Backoff,
    reconnect: Instant,
}

impl Hints {
    fn disconnect(&mut self, error: Error) -> Result<()> {
        match error {
            Error::ResyncRequired => self.last = None,
            Error::Unsupported("events") | Error::Http { status: 404, .. } => {}
            e if temporary(&e) => {}
            e => return Err(e),
        }
        self.stream = None;
        self.reconnect = Instant::now() + self.retry.next();
        Ok(())
    }

    async fn connect(&mut self, client: &Client) -> Result<bool> {
        if self.stream.is_some() || Instant::now() < self.reconnect {
            return Ok(false);
        }
        // A stalled SSE handshake must not block polling indefinitely.
        let open = async {
            client.capabilities().await?.require("events")?;
            client.watch(self.last).await
        };
        match timeout(Duration::from_secs(3), open)
            .await
            .unwrap_or(Err(Error::Timeout))
        {
            Ok(stream) => {
                self.stream = Some(stream);
                Ok(true)
            }
            Err(error) => {
                self.disconnect(error)?;
                Ok(false)
            }
        }
    }

    async fn wait(&mut self) -> Result<&'static str> {
        let mut until = Instant::now() + PERIOD;
        let Some(stream) = &mut self.stream else {
            sleep_until(until.min(self.reconnect)).await;
            return Ok("periodic");
        };
        let mut source = "periodic";
        // Coalesce replay bursts. Even an endless stream of unrelated events
        // cannot postpone the periodic pending scan.
        while Instant::now() < until {
            match timeout_at(until, stream.next_event()).await {
                Err(_) => break,
                Ok(Err(error)) => {
                    self.disconnect(error)?;
                    return Ok("disconnected");
                }
                Ok(Ok(event)) => {
                    if self.last != Some(event.event_id)
                        && matches!(event.kind, EventType::InboxUpdated)
                    {
                        source = "event";
                        until = until.min(Instant::now() + Duration::from_millis(200));
                    }
                    self.last = Some(event.event_id);
                }
            }
        }
        self.retry = Backoff::default();
        Ok(source)
    }
}

impl Online {
    pub async fn run(self, ctx: &Context) -> CliResult<u8> {
        let session = self
            .session
            .ok_or(Error::InvalidInput("online requires --session"))?;
        if self.once {
            // A hard deadline may interrupt a write. Never imply rollback.
            return timeout(Duration::from_secs(60), self.listen(ctx, session))
                .await
                .map_err(|_| Error::OutcomeUnknown)?;
        }

        let mut stop = signal(SignalKind::terminate()).map_err(|_| Error::Transport)?;
        let mut interrupt = signal(SignalKind::interrupt()).map_err(|_| Error::Transport)?;
        tokio::select! {
            biased;
            _ = stop.recv() => Ok(0),
            _ = interrupt.recv() => Ok(0),
            r = self.listen(ctx, session) => r,
        }
    }

    async fn listen(&self, ctx: &Context, session: Uuid) -> CliResult<u8> {
        let mut hints = Hints {
            stream: None,
            last: None,
            retry: Backoff::default(),
            reconnect: Instant::now(),
        };
        let mut retry = Backoff::default();
        let mut pinned: Option<Policy> = None;
        let mut attempts = VecDeque::new();
        let mut after = None;
        let mut source = if self.once { "once" } else { "startup" };
        loop {
            // Recheck local expiry, private permissions and the live binding.
            let local = self.input.as_deref().map(Policy::load).transpose()?;
            let client = ctx.session(local.as_ref().map(|p| p.group_id.as_str()))?;
            let mut report = Report {
                source,
                ..Report::default()
            };
            let result = async {
                let current = match local {
                    Some(policy) => policy,
                    None if self.approved => Policy::approved(&client).await?,
                    None => return Err(INVALID),
                };
                // Neither an edited file nor a replacement Console approval
                // may silently change the running listener's authority.
                if pinned.as_ref().is_some_and(|p| p != &current) {
                    return Err(Error::InvalidInput(
                        "online policy changed; review and restart",
                    ));
                }
                let policy = pinned.get_or_insert(current);
                policy.verify(&client, session).await?;
                if !self.approved
                    && policy.workspace_id == "intranet"
                    && Policy::approved(&client).await? != *policy
                {
                    return Err(Error::InvalidInput(
                        "online policy differs from device approval",
                    ));
                }
                if !self.once && hints.connect(&client).await? && source != "startup" {
                    report.source = "reconnect";
                    after = None;
                }
                report.listening = hints.stream.is_some();
                let mut mailbox = Mailbox {
                    policy,
                    session,
                    attempts: &mut attempts,
                };
                mailbox.scan(&client, after, &mut report).await
            }
            .await;
            match result {
                Ok(_) if self.once => return Ok(emit(&report)),
                Ok(cursor) => {
                    retry = Backoff::default();
                    after = cursor;
                    if report.source != "periodic" || report.answered + report.recovered > 0 {
                        let status = emit(&report);
                        if status != 0 {
                            return Ok(status);
                        }
                    }
                }
                Err(error) if !self.once && temporary(&error) => {
                    let delay = retry.next();
                    let status = emit(&json!({"status":"retry","delay_seconds":delay.as_secs()}));
                    if status != 0 {
                        return Ok(status);
                    }
                    sleep(delay).await;
                    after = None;
                    source = "retry";
                    continue;
                }
                Err(error) => return Err(error.into()),
            }
            source = if after.is_some() {
                sleep(Duration::from_secs(1)).await;
                "catchup"
            } else {
                hints.wait().await?
            };
        }
    }
}
