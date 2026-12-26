//! Loopback-only prototype. A running proxy never seeds data or changes the schema.

mod http;

use ant_postgres::Database;
use std::{env, future::IntoFuture, net::SocketAddr, time::Duration};
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::watch;
use tokio::time::timeout;

async fn publish(db: Database, mut drain: watch::Receiver<bool>) {
    let mut interval = tokio::time::interval(Duration::from_millis(250));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut sweep = tokio::time::interval(Duration::from_secs(2));
    loop {
        tokio::select! {
            _=drain.changed()=>return,
            _=interval.tick()=>{
                if let Err(e)=db.index_one().await {eprintln!("Directory activation deferred: {e}");}
            },
            _=sweep.tick()=>{
                if let Err(e)=db.sweep_sources().await {eprintln!("Source reconciliation deferred: {e}");}
            }
        }
    }
}

#[tokio::main(worker_threads = 4)]
async fn main() -> Result<(), &'static str> {
    let url = env::var("ANTCOLONY_DATABASE_URL")
        .map_err(|_| "Missing ANTCOLONY_DATABASE_URL; see make sandbox")?;
    let address: SocketAddr = env::var("ANTCOLONY_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8787".into())
        .parse()
        .map_err(|_| "Invalid ANTCOLONY_BIND")?;
    if !address.ip().is_loopback() {
        return Err("This development proxy only accepts a loopback address");
    }
    let database = Database::connect(&url)
        .await
        .map_err(|_| "Database unavailable")?;
    let mut terminate =
        signal(SignalKind::terminate()).map_err(|_| "Signal handler unavailable")?;
    let (drain, mut draining) = watch::channel(false);
    let router = match env::var("ANTCOLONY_INGEST_ONLY").as_deref() {
        Ok("1") => {
            database
                .ingest_ready()
                .await
                .map_err(|_| "Import schema or role not ready")?;
            if env::var("ANTCOLONY_INDEX_OFF").as_deref() != Ok("1") {
                tokio::spawn(publish(database.clone(), draining.clone()));
            }
            http::ingest_router(database)
        }
        Err(env::VarError::NotPresent) | Ok("0") => {
            database.ready().await.map_err(|_| "Schema not ready")?;
            http::router(database, draining.clone())
        }
        _ => return Err("Invalid listener mode"),
    }
    .into_make_service_with_connect_info::<http::sse::StreamSocket>();
    let listener = TcpListener::bind(address)
        .await
        .map_err(|_| "Cannot bind proxy")?;
    println!(
        "Listening on http://{}",
        listener.local_addr().map_err(|_| "Missing local address")?
    );
    let server = axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            let _ = draining.changed().await;
        })
        .into_future();
    tokio::pin!(server);
    tokio::select! {
        result = &mut server => return result.map_err(|_| "Proxy stopped unexpectedly"),
        _ = terminate.recv() => (),
        _ = tokio::signal::ctrl_c() => (),
    }
    // Stop accepting and give active streams one bounded catch-up window.
    drain.send_replace(true);
    match timeout(Duration::from_secs(4), server).await {
        Ok(result) => result.map_err(|_| "Proxy stopped unexpectedly"),
        Err(_) => {
            eprintln!("Proxy drain deadline reached; resume from the last processed cursor");
            Ok(())
        }
    }
}
