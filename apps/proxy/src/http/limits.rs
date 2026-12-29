//! Bound admission before reading a body or starting a business transaction.

use super::{App, Failure, single_header};
use ant_application::{Error, SessionKey};
use axum::{
    extract::{MatchedPath, Request, State},
    http::Method,
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::{
    sync::{
        LazyLock,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use tokio::{
    sync::{Semaphore, SemaphorePermit},
    time::timeout,
};
use uuid::Uuid;

// Per process, not per connection, clone or caller-controlled key. The
// eight-slot SQLx pool is the final cap. Even with LISTEN and three SSE reads,
// at most one low-priority query competes with mail, auth and revocation.
static MAIL: Lane = Lane::new("mail", 4, 96, 500);
static KNOWLEDGE: Lane = Lane::new("knowledge", 1, 8, 150);
static CONTROL: Lane = Lane::new("control", 2, 32, 500);
const ADMISSION: Duration = Duration::from_millis(750);
const RELEASE: Duration = Duration::from_millis(100);
const QUERY: Duration = Duration::from_secs(4);

struct Lane {
    name: &'static str,
    active: Semaphore,
    queue: Semaphore,
    max_wait: Duration,
    attempts: AtomicU64,
    rejected: AtomicU64,
    max_queue_ms: AtomicU64,
    max_pool_ms: AtomicU64,
    next_alert_ms: AtomicU64,
    last_pressure_ms: AtomicU64,
}

impl Lane {
    const fn new(name: &'static str, active: usize, waiting: usize, wait_ms: u64) -> Self {
        Self {
            name,
            active: Semaphore::const_new(active),
            queue: Semaphore::const_new(waiting),
            max_wait: Duration::from_millis(wait_ms),
            attempts: AtomicU64::new(0),
            rejected: AtomicU64::new(0),
            max_queue_ms: AtomicU64::new(0),
            max_pool_ms: AtomicU64::new(0),
            next_alert_ms: AtomicU64::new(0),
            last_pressure_ms: AtomicU64::new(0),
        }
    }

    async fn enter(&self) -> Result<SemaphorePermit<'_>, &'static str> {
        if let Ok(permit) = self.active.try_acquire() {
            return Ok(permit);
        }
        // Waiting for SQLx or a body must not create an unbounded waiter list.
        // Both permits are cancellation-safe; no connection is held in line.
        let _queued = self.queue.try_acquire().map_err(|_| "queue_full")?;
        match timeout(self.max_wait, self.active.acquire()).await {
            Ok(Ok(permit)) => Ok(permit),
            _ => Err("queue_timeout"),
        }
    }

    fn reject(&self, reason: &'static str, error: Error) -> Response {
        self.rejected.fetch_add(1, Relaxed);
        self.observe(Some(reason));
        Failure(error).into_response()
    }

    // Fixed labels and aggregates only. At most one warning per lane per
    // interval, and one recovery after a quiet interval with successful work.
    fn observe(&self, pressure: Option<&'static str>) {
        static START: LazyLock<Instant> = LazyLock::new(Instant::now);
        const INTERVAL_MS: u64 = 5_000;
        let next = self.next_alert_ms.load(Relaxed);
        if next == 0 && pressure.is_none() {
            return;
        }
        let now = START.elapsed().as_millis() as u64;
        let (signal, reason, until) = if let Some(reason) = pressure {
            self.last_pressure_ms.fetch_max(now, Relaxed);
            ("warning", reason, now + INTERVAL_MS)
        } else if now >= self.last_pressure_ms.load(Relaxed) + INTERVAL_MS {
            ("recovered", "ok", 0)
        } else {
            return;
        };
        if now >= next
            && self
                .next_alert_ms
                .compare_exchange(next, until, Relaxed, Relaxed)
                .is_ok()
        {
            eprintln!(
                "ant_limit lane={} signal={signal} reason={reason} elapsed_ms={now} attempts={} rejected={} max_queue_ms={} max_pool_ms={}",
                self.name,
                self.attempts.load(Relaxed),
                self.rejected.load(Relaxed),
                self.max_queue_ms.swap(0, Relaxed),
                self.max_pool_ms.swap(0, Relaxed),
            );
        }
    }
}

fn lane(method: &Method, path: &str) -> Option<&'static Lane> {
    // Axum strips the nesting prefix. Never classify by a substring in a
    // caller-chosen group name, identifier or query parameter.
    let path = path.strip_prefix("/ant/v1").unwrap_or(path);
    if matches!(
        path,
        "/events" | "/capabilities" | "/access/groups/{g}/join"
    ) {
        return None;
    }
    if *method == Method::DELETE {
        return Some(&CONTROL);
    }
    let Some((_, rest)) = path
        .strip_prefix("/groups/")
        .and_then(|s| s.split_once('/'))
    else {
        return Some(
            match path.strip_prefix("/me/").and_then(|s| s.split('/').next()) {
                Some("memories" | "model-traces") => &KNOWLEDGE,
                _ => &CONTROL,
            },
        );
    };
    Some(match rest.split('/').next() {
        Some("join" | "invitations" | "access-policy" | "group-key") => &CONTROL,
        Some("inbox") if rest == "inbox/automation/stop" => &CONTROL,
        Some("sources") if *method == Method::POST && rest.ends_with("/cancel") => &CONTROL,
        Some(
            "sources" | "knowledge" | "assets" | "reviews" | "agents" | "triage" | "models"
            | "audit",
        ) => &KNOWLEDGE,
        _ => &MAIL,
    })
}

pub(super) async fn guard(State(app): State<App>, req: Request, next: Next) -> Response {
    let path = req
        .extensions()
        .get::<MatchedPath>()
        .map_or(req.uri().path(), MatchedPath::as_str);
    let Some(lane) = lane(req.method(), path) else {
        return next.run(req).await;
    };
    let Some(session) = req.extensions().get::<SessionKey>().cloned().or_else(|| {
        single_header(req.headers(), "authorization")
            .and_then(|value| value.strip_prefix("Bearer "))
            .and_then(|value| SessionKey::from_bearer(value).ok())
    }) else {
        return next.run(req).await;
    };
    let Some(&request_id) = req.extensions().get::<Uuid>() else {
        return Failure(Error::Unavailable).into_response();
    };

    lane.attempts.fetch_add(1, Relaxed);
    let start = Instant::now();
    let permit = lane.enter().await;
    let wait_ms = start.elapsed().as_millis() as u64;
    lane.max_queue_ms.fetch_max(wait_ms, Relaxed);
    let _permit = match permit {
        Ok(permit) => permit,
        Err(reason) => return lane.reject(reason, Error::Limited),
    };
    let admission = app.db.admit_request(&session, lane.name, request_id);
    let budget = match timeout(ADMISSION, admission).await {
        Ok(Ok(budget)) => budget,
        Ok(Err(error)) => return lane.reject("admission_error", error),
        Err(_) => return lane.reject("admission_timeout", Error::Unavailable),
    };
    let pool_ms = budget.pool_wait.as_millis() as u64;
    lane.max_pool_ms.fetch_max(pool_ms, Relaxed);
    if let Some(reason) = budget.rejected {
        return lane.reject(reason, Error::Limited);
    }

    // The handler still checks the original credential and current grants,
    // including Owner-only operations and invalid/expired agent sessions.
    let response = if lane.name == "knowledge" {
        timeout(QUERY, next.run(req))
            .await
            .unwrap_or_else(|_| Failure(Error::Unavailable).into_response())
    } else {
        next.run(req).await
    };
    // A cleanup failure cannot turn a committed response into a failed one,
    // or turn a transaction error into 429. Cancelled requests expire in PG.
    let signal = if !matches!(timeout(RELEASE, budget.release(&app.db)).await, Ok(Ok(()))) {
        Some("release_error")
    } else if response.extensions().get::<Error>() == Some(&Error::Unavailable) {
        Some("handler_unavailable")
    } else if pool_ms >= 50 {
        Some("pool_wait")
    } else if wait_ms >= 100 {
        Some("queue_wait")
    } else {
        None
    };
    if signal.is_some() || response.status().is_success() {
        lane.observe(signal);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bounded_waiters_time_out_and_release_capacity() {
        let gate = Lane::new("mail", 1, 1, 5);
        let busy = gate.enter().await.unwrap();
        let waiting = gate.queue.try_acquire().unwrap();
        assert!(matches!(gate.enter().await, Err("queue_full")));
        drop(waiting);
        assert!(matches!(gate.enter().await, Err("queue_timeout")));
        assert_eq!(gate.queue.available_permits(), 1);
        drop(busy);
        assert!(gate.enter().await.is_ok());
    }

    #[test]
    fn classify_only_static_route_segments() {
        let get = |path| lane(&Method::GET, path).map(|l| l.name);
        assert_eq!(get("/events"), None);
        assert_eq!(get("/ant/v1/events"), None);
        assert_eq!(get("/groups/knowledge/inbox"), Some("mail"));
        assert_eq!(get("/groups/events/sources"), Some("knowledge"));
        assert_eq!(get("/groups/g/sources/s/runs/cancel"), Some("knowledge"));
        assert_eq!(get("/ant/v1/me/memories/{id}"), Some("knowledge"));
        assert_eq!(get("/operations/resolve"), Some("control"));
        assert_eq!(
            lane(&Method::POST, "/groups/g/inbox/automation/stop")
                .unwrap()
                .name,
            "control"
        );
        assert_eq!(
            lane(&Method::DELETE, "/groups/g/sources/s").unwrap().name,
            "control"
        );
    }
}
