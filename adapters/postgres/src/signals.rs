use super::{Database, Tx, db_error};
use ant_application::{Error, Result};
use ant_ports::{Adapter, AdapterInfo, Call, Capability, INTERFACE_VERSION, NotificationSink};
use sqlx::postgres::PgListener;
use std::cell::RefCell;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};
use tokio::sync::watch;
use uuid::Uuid;

const CHANNEL: &str = "ant_wakeup";
const OUTBOX: &str = "event_outbox";
const PUBLISHER: &str = "ant_worker";
const BATCH: usize = 128;

/// The synchronous port stages a transaction-local write set. The recipient is
/// the proxies' channel, never a mailbox. Only `commit` can publish this batch.
#[derive(Default)]
struct WakeupBatch(RefCell<Vec<Uuid>>);

impl Adapter for WakeupBatch {
    fn info(&self) -> AdapterInfo {
        AdapterInfo {
            interface_version: INTERFACE_VERSION,
            capabilities: &[Capability::Notify],
            max_items: BATCH,
            max_bytes_per_item: 36,
        }
    }
}

impl NotificationSink for WakeupBatch {
    fn notify(&self, call: &Call, recipient: &str, event_id: &str) -> ant_ports::Result<()> {
        call.check()?;
        if call.group_id != OUTBOX || call.subject != PUBLISHER || recipient != CHANNEL {
            return Err(ant_ports::Error::Denied);
        }
        let info = self.info();
        if event_id.len() != info.max_bytes_per_item {
            return Err(ant_ports::Error::InvalidManifest);
        }
        let id = Uuid::parse_str(event_id).map_err(|_| ant_ports::Error::InvalidManifest)?;
        let mut ids = self.0.borrow_mut();
        if !ids.contains(&id) {
            if ids.len() >= info.max_items {
                return Err(ant_ports::Error::LimitExceeded);
            }
            ids.push(id);
        }
        Ok(())
    }
}

fn sink_error(_: ant_ports::Error) -> Error {
    Error::Unavailable
}

impl WakeupBatch {
    async fn commit(self, mut tx: Tx, call: &Call<'_>) -> Result<()> {
        let ids = self.0.into_inner();
        if !ids.is_empty() {
            call.check().map_err(sink_error)?;
            let marked = sqlx::query(
                "UPDATE event_outbox SET hinted_at=clock_timestamp()
                  WHERE event_id=ANY($1) AND hinted_at IS NULL",
            )
            .bind(&ids)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            if marked.rows_affected() != ids.len() as u64 {
                return Err(Error::Unavailable);
            }
            // PostgreSQL delivers NOTIFY only on commit. A failed publish or
            // cancellation rolls the markers back along with the wake-up.
            sqlx::query("SELECT pg_notify($1, '')")
                .bind(CHANNEL)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        }
        call.check().map_err(sink_error)?;
        tx.commit().await.map_err(db_error)
    }
}

impl Database {
    /// Optional latency hint after a committed revocation. This is not an
    /// outbox acknowledgement: losing it only delays the next reauthorization.
    pub(super) async fn wake_after_revocation(&self) {
        let _ = tokio::time::timeout(
            Duration::from_millis(250),
            sqlx::query("SELECT pg_notify($1, '')")
                .bind(CHANNEL)
                .execute(&self.0),
        )
        .await;
    }

    /// A worker may claim opaque event IDs, not recipients or message bodies.
    /// Claim order affects wake-up latency only, never the reader's order.
    pub async fn publish_hints(&self, cancelled: &AtomicBool) -> Result<()> {
        let sink = WakeupBatch::default();
        let info = sink.info();
        info.require(&[Capability::Notify]).map_err(sink_error)?;
        let call = Call {
            group_id: OUTBOX,
            subject: PUBLISHER,
            deadline: Instant::now() + Duration::from_secs(4),
            cancelled,
        };
        tokio::time::timeout_at(call.deadline.into(), async {
            call.check().map_err(sink_error)?;
            let mut tx = self.0.begin().await.map_err(db_error)?;
            let ids = sqlx::query_scalar::<_, Uuid>(
                "SELECT event_id FROM event_outbox WHERE hinted_at IS NULL
                 ORDER BY created_at, event_id LIMIT $1 FOR UPDATE SKIP LOCKED",
            )
            .bind(info.max_items as i64)
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error)?;
            for id in ids {
                sink.notify(&call, CHANNEL, &id.to_string())
                    .map_err(sink_error)?;
            }
            sink.commit(tx, &call).await
        })
        .await
        .map_err(|_| Error::Unavailable)?
    }

    pub async fn purge_expired_receipts(&self) -> Result<()> {
        sqlx::query(
            "DELETE FROM command_receipts WHERE receipt_id IN (
                SELECT receipt_id FROM command_receipts WHERE expires_at <= now()
                ORDER BY expires_at LIMIT 500 FOR UPDATE SKIP LOCKED
             )",
        )
        .execute(&self.0)
        .await
        .map_err(db_error)?;
        Ok(())
    }

    /// One listener per proxy, not per session. Coalescing wake-ups is safe:
    /// every subscriber reads durable events with its own authorized cursor.
    pub fn wakeups(&self) -> watch::Receiver<()> {
        let pool = self.0.clone();
        let (tx, rx) = watch::channel(());
        tokio::spawn(async move {
            while !tx.is_closed() {
                if let Ok(mut pg) = PgListener::connect_with(&pool).await
                    && pg.listen(CHANNEL).await.is_ok()
                {
                    // Make the reconnect boundary explicit, even on an IO error.
                    pg.eager_reconnect(false);
                    // Catch up after LISTEN is effective, including reconnects.
                    tx.send_replace(());
                    loop {
                        tokio::select! {
                            _ = tx.closed() => return,
                            result = pg.try_recv() => match result {
                                Ok(Some(_)) => { tx.send_replace(()); }
                                Ok(None) | Err(_) => break,
                            }
                        }
                    }
                }
                tokio::select! {
                    _ = tx.closed() => return,
                    _ = tokio::time::sleep(Duration::from_secs(1)) => (),
                }
            }
        });
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ant_ports::Error as PortError;
    use std::sync::atomic::Ordering;

    #[test]
    fn sink_checks_capability_identity_deadline_and_cancellation_before_staging() {
        let sink = WakeupBatch::default();
        let mut info = sink.info();
        info.require(&[Capability::Notify]).unwrap();
        assert_eq!(
            info.require(&[Capability::Receive]),
            Err(PortError::Unsupported(Capability::Receive))
        );
        info.interface_version = 0;
        assert_eq!(
            info.require(&[Capability::Notify]),
            Err(PortError::IncompatibleVersion { actual: 0 })
        );
        let cancelled = AtomicBool::new(false);
        let call = Call {
            group_id: OUTBOX,
            subject: PUBLISHER,
            deadline: Instant::now() + Duration::from_secs(10),
            cancelled: &cancelled,
        };
        let id = Uuid::new_v4().to_string();
        for invalid in [
            Call {
                subject: "",
                ..call
            },
            Call {
                subject: "ant_proxy",
                ..call
            },
            Call {
                group_id: "pd-routing",
                ..call
            },
        ] {
            assert_eq!(sink.notify(&invalid, CHANNEL, &id), Err(PortError::Denied));
        }
        assert_eq!(sink.notify(&call, "cache-b", &id), Err(PortError::Denied));
        assert_eq!(
            sink.notify(&call, CHANNEL, "not an event id"),
            Err(PortError::InvalidManifest)
        );
        let expired = Call {
            deadline: Instant::now(),
            ..call
        };
        assert_eq!(
            sink.notify(&expired, CHANNEL, &id),
            Err(PortError::DeadlineExceeded)
        );
        cancelled.store(true, Ordering::Release);
        assert_eq!(sink.notify(&call, CHANNEL, &id), Err(PortError::Cancelled));
        assert!(sink.0.borrow().is_empty());
    }

    #[test]
    fn batch_is_bounded_and_repeatable_by_event_id() {
        let call = Call {
            group_id: OUTBOX,
            subject: PUBLISHER,
            deadline: Instant::now() + Duration::from_secs(10),
            cancelled: &AtomicBool::new(false),
        };
        let sink = WakeupBatch::default();
        for _ in 0..BATCH {
            let id = Uuid::new_v4().to_string();
            sink.notify(&call, CHANNEL, &id).unwrap();
            sink.notify(&call, CHANNEL, &id).unwrap();
        }
        assert_eq!(
            sink.notify(&call, CHANNEL, &Uuid::new_v4().to_string()),
            Err(PortError::LimitExceeded)
        );
        assert_eq!(sink.0.into_inner().len(), BATCH);
    }
}
