//! Bounded service queue consumer. Only the server can requeue a request;
//! neither a heartbeat nor a result submission renews the 60-second lease.

use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
    time::Duration,
};

use ant_client::{
    Error, Result,
    runtime::{Action, Details, Mode, Queue, Receipt, Request, RuntimeClient},
};
use serde::Serialize;
use tokio::{
    signal::unix::{SignalKind, signal},
    task::JoinSet,
    time::{Instant, MissedTickBehavior, interval_at, sleep_until, timeout, timeout_at},
};
use uuid::Uuid;

use super::{handler::Policy, now};
use crate::{CliResult, emit};

const HEARTBEAT: Duration = Duration::from_secs(15);
const MODE_MISMATCH: Error = Error::InvalidInput("runtime policy does not match the service mode");

struct Service {
    client: RuntimeClient,
    policy: Policy,
}

#[derive(Serialize)]
struct Report {
    service_id: Uuid,
    mode: Mode,
    calls: u16,
    results: u16,
    declined: u16,
    conflicts: u16,
    pending: usize,
    uncertain: usize,
    unhandled: usize,
}

enum Completion {
    Result,
    Declined,
    Conflict,
}

fn key() -> String {
    Uuid::new_v4().to_string()
}

fn jitter() -> Duration {
    Duration::from_millis(u64::from(Uuid::new_v4().as_bytes()[0]))
}

// Retry a single read or an identical, receipt-backed runtime write. Never
// put a handler, a generated key or a second operation inside this closure.
async fn exchange<T, F: Future<Output = Result<T>>>(
    until: Instant,
    expired: Error,
    mut send: impl FnMut() -> F,
) -> Result<T> {
    let mut unknown = false;
    let mut delay = 1;
    loop {
        if Instant::now() >= until {
            return Err(expired);
        }
        let error = match timeout_at(until, send()).await {
            Ok(Ok(value)) => return Ok(value),
            Ok(Err(error)) => error,
            Err(_) => return Err(expired),
        };
        unknown |= matches!(error, Error::OutcomeUnknown);
        let transient = matches!(
            error,
            Error::Transport
                | Error::Timeout
                | Error::OutcomeUnknown
                | Error::Http {
                    status: 429 | 502..=504,
                    ..
                }
        );
        // The Proxy's Retry-After is one second. A later rejection cannot
        // prove that an earlier write with a lost reply did not commit.
        let next = Instant::now() + Duration::from_secs(delay) + jitter();
        if !transient || delay > 4 || next >= until {
            return Err(if unknown {
                Error::OutcomeUnknown
            } else {
                error
            });
        }
        sleep_until(next).await;
        delay *= 2;
    }
}

impl Service {
    async fn heartbeat(&self, accepting: bool, active: usize) -> Result<()> {
        let load = (active * 100 / usize::from(self.policy.concurrency)) as u8;
        let key = key();
        let actual = exchange(Instant::now() + HEARTBEAT, Error::OutcomeUnknown, || {
            self.client.heartbeat(&key, accepting, load)
        })
        .await?;
        if actual.mode != self.policy.mode {
            return Err(MODE_MISMATCH);
        }
        Ok(())
    }

    async fn poll(&self, after: Option<Uuid>, at: Instant) -> Result<Queue> {
        sleep_until(at).await;
        exchange(Instant::now() + HEARTBEAT, Error::Timeout, || async {
            timeout(Duration::from_secs(3), self.client.queue(after))
                .await
                .unwrap_or(Err(Error::Timeout))
        })
        .await
    }

    async fn act(&self, id: Uuid, action: &Action, until: Instant) -> Result<Receipt> {
        let key = key();
        exchange(until, Error::OutcomeUnknown, || {
            self.client.act(id, &key, action, None)
        })
        .await
    }

    async fn work(&self, request: Request) -> Result<Completion> {
        let remaining = request.deadline.saturating_sub(now()?);
        if remaining <= 1 {
            return Ok(Completion::Conflict);
        }
        let id = request.request_id;
        let limit = Instant::now() + Duration::from_secs(remaining.min(60));
        let lease = match self.act(id, &Action::Accept {}, limit).await {
            Ok(lease) => lease,
            Err(Error::Http { status: 409, .. }) => return Ok(Completion::Conflict),
            Err(error) => return Err(error),
        };
        let epoch = lease.lease_epoch.ok_or(Error::OutcomeUnknown)?;
        let expires = lease.lease_until.ok_or(Error::OutcomeUnknown)?;
        let remaining = expires.saturating_sub(now()?).min(60);
        let until = limit.min(Instant::now() + Duration::from_secs(remaining));
        let cutoff = until - Duration::from_secs(1);
        let details = exchange(cutoff, Error::Timeout, || self.client.show(id)).await?;
        if !same_lease(&request, &lease, &details) || Instant::now() >= cutoff {
            return Err(Error::ResyncRequired);
        }

        let action = self.policy.invoke(&details, epoch, cutoff).await;
        if Instant::now() >= until || now()? >= expires {
            return Err(Error::OutcomeUnknown);
        }
        let action = match action {
            Ok(action) if self.client.check_action(&action).is_ok() => action,
            _ => {
                // Report a single uncertain outcome; never retry the handler.
                let uncertain = Action::Uncertain { lease_epoch: epoch };
                let _ = self.act(id, &uncertain, until).await;
                return Err(Error::OutcomeUnknown);
            }
        };
        let receipt = self.act(id, &action, until).await?;
        match receipt.status.as_str() {
            "result" => Ok(Completion::Result),
            "declined" => Ok(Completion::Declined),
            _ => Err(Error::OutcomeUnknown),
        }
    }
}

pub(super) fn same_lease(queued: &Request, lease: &Receipt, details: &Details) -> bool {
    let current = &details.request;
    current.service_id == queued.service_id
        && current.run_id == queued.run_id
        && current.request_id == queued.request_id
        && current.step_id == queued.step_id
        && current.capability == queued.capability
        && current.version == queued.version
        && current.requester == queued.requester
        && current.deadline == queued.deadline
        && current.mode == queued.mode
        && current.status == "accepted"
        && queued.attempts.checked_add(1) == Some(current.attempts)
        && details.run_status == "running"
        && details.result_id.is_none()
        && lease.request_id == current.request_id
        && lease
            .lease_epoch
            .is_some_and(|e| e.get() == details.lease_epoch)
        && lease
            .lease_until
            .is_some_and(|until| until <= current.deadline)
        && lease.lease_until == details.lease_until
}

pub(super) async fn serve(client: RuntimeClient, policy: Policy, once: bool) -> CliResult<u8> {
    policy.preflight(&client)?;
    let notify = policy.mode == Mode::Interactive;
    let mut report = Report {
        service_id: client.service_id(),
        mode: policy.mode,
        calls: 0,
        results: 0,
        declined: 0,
        conflicts: 0,
        pending: 0,
        uncertain: 0,
        unhandled: 0,
    };
    let service = Arc::new(Service { client, policy });
    let mut terminate = signal(SignalKind::terminate()).map_err(|_| Error::Transport)?;
    let mut interrupt = signal(SignalKind::interrupt()).map_err(|_| Error::Transport)?;
    if !notify {
        service.heartbeat(true, 0).await?;
    }
    let mut pulse = interval_at(Instant::now() + HEARTBEAT, HEARTBEAT);
    pulse.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut jobs = JoinSet::new();
    let mut batch = VecDeque::new();
    let mut attempted = HashSet::new();
    let mut previous = Vec::new();
    let mut snapshot = Vec::new();
    let mut after = None;
    let mut pages = 0;
    let mut next_poll = Instant::now();
    let mut end_of_scan = false;

    loop {
        while jobs.len() < usize::from(service.policy.concurrency)
            && report.calls < service.policy.max_calls
            && let Some(request) = batch.pop_front()
        {
            report.calls += 1;
            let worker = Arc::clone(&service);
            jobs.spawn(async move { worker.work(request).await });
        }
        let idle = jobs.is_empty();
        if idle && (report.calls >= service.policy.max_calls || (once && end_of_scan)) {
            break;
        }
        tokio::select! {
            biased;
            _ = terminate.recv() => break,
            _ = interrupt.recv() => break,
            completed = jobs.join_next(), if !idle => {
                match completed.ok_or(Error::OutcomeUnknown)?.map_err(|_| Error::OutcomeUnknown)?? {
                    Completion::Result => report.results += 1,
                    Completion::Declined => report.declined += 1,
                    Completion::Conflict => report.conflicts += 1,
                }
            }
            _ = pulse.tick(), if !notify => {
                service.heartbeat(report.calls < service.policy.max_calls, jobs.len()).await?;
            }
            page = service.poll(after, next_poll), if idle => {
                let page = page?;
                if after.is_none() {
                    report.pending = 0;
                    report.uncertain = 0;
                    report.unhandled = 0;
                    snapshot.clear();
                    pages = 0;
                }
                pages += 1;
                for request in page.requests {
                    if request.mode != service.policy.mode {
                        return Err(MODE_MISMATCH.into());
                    }
                    let uncertain = request.status == "uncertain";
                    if uncertain || notify || !service.policy.handles(&request.step_id) {
                        snapshot.push((request.request_id, uncertain));
                        if uncertain {
                            report.uncertain += 1;
                        } else if notify {
                            report.pending += 1;
                        } else {
                            report.unhandled += 1;
                        }
                    } else if request.deadline > now()? + 1 && attempted.insert(request.request_id) {
                        batch.push_back(request);
                    }
                }
                after = page.next_cursor;
                end_of_scan = after.is_none();
                if end_of_scan {
                    if !once && previous != snapshot {
                        let status = emit(&report);
                        if status != 0 {
                            return Ok(status);
                        }
                        previous.clone_from(&snapshot);
                    }
                    next_poll = Instant::now() + Duration::from_secs(2) + jitter();
                } else if pages >= 100 {
                    return Err(Error::ResyncRequired.into());
                }
            }
        }
    }
    if !jobs.is_empty() {
        jobs.shutdown().await;
        return Err(Error::OutcomeUnknown.into());
    }
    if !notify && !once {
        service.heartbeat(false, 0).await?;
    }
    Ok(emit(&report))
}
