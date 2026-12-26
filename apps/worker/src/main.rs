//! A notification hint is deliberately separate from the business transaction.

use ant_postgres::Database;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::signal::unix::{SignalKind, signal};
use tokio::time::{MissedTickBehavior, interval, timeout};

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), &'static str> {
    let url =
        std::env::var("ANTCOLONY_DATABASE_URL").map_err(|_| "Missing ANTCOLONY_DATABASE_URL")?;
    let db = Database::connect(&url)
        .await
        .map_err(|_| "Database unavailable")?;
    db.ready().await.map_err(|_| "Schema not ready")?;
    let mut terminate =
        signal(SignalKind::terminate()).map_err(|_| "Signal handler unavailable")?;
    let cancelled = AtomicBool::new(false);
    let batches = run(&db, &cancelled);
    tokio::pin!(batches);
    tokio::select! {
        _ = terminate.recv() => (),
        _ = tokio::signal::ctrl_c() => (),
        _ = &mut batches => return Ok(()),
    }
    cancelled.store(true, Ordering::Release);
    // Stop claiming batches. Any uncommitted transaction is safe to retry.
    let _ = timeout(Duration::from_secs(2), batches).await;
    Ok(())
}

async fn run(db: &Database, cancelled: &AtomicBool) {
    let mut publish = interval(Duration::from_millis(250));
    let mut cleanup = interval(Duration::from_secs(60));
    publish.set_missed_tick_behavior(MissedTickBehavior::Skip);
    cleanup.set_missed_tick_behavior(MissedTickBehavior::Skip);
    while !cancelled.load(Ordering::Acquire) {
        let batch = tokio::select! {
            _ = publish.tick() => db.publish_hints(cancelled).await,
            _ = cleanup.tick() => db.purge_expired_receipts().await,
        };
        if batch.is_err() && !cancelled.load(Ordering::Acquire) {
            eprintln!("Worker batch failed; retrying from durable state");
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}
