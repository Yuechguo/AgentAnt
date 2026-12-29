//! Loopback-only backend. A running proxy never seeds data or changes the schema.

mod federation;
mod http;

use ant_postgres::Database;
use federation::LoginMode;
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

async fn workflow_clock(db: Database, mut drain: watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = drain.changed() => return,
            _ = tick.tick() => {
                if let Err(error) = db.workflow_tick().await {
                    eprintln!("Workflow clock deferred: {error}");
                }
            }
        }
    }
}

#[tokio::main(worker_threads = 4)]
async fn main() -> Result<(), &'static str> {
    let url = env::var("AGENTANT_DATABASE_URL")
        .map_err(|_| "Missing AGENTANT_DATABASE_URL; see make sandbox")?;
    let address: SocketAddr = env::var("AGENTANT_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8787".into())
        .parse()
        .map_err(|_| "Invalid AGENTANT_BIND")?;
    if !address.ip().is_loopback() {
        return Err("The proxy only accepts a loopback address");
    }
    let login = LoginMode::load()?;
    let group_key = match env::var("AGENTANT_GROUP_KEY_JOIN").as_deref() {
        Err(env::VarError::NotPresent) | Ok("0") => false,
        Ok("1") if matches!(login, LoginMode::Intranet(_)) => true,
        _ => return Err("AGENTANT_GROUP_KEY_JOIN=1 requires an intranet HTTP or HTTPS site"),
    };
    let database = match &login {
        LoginMode::Lab => Database::connect(&url).await,
        LoginMode::Intranet(_) => Database::connect_intranet(&url, group_key).await,
        LoginMode::Enterprise(issuer) => {
            Database::connect_federated(&url, &issuer.policy.issuer).await
        }
    }
    .map_err(|_| "Database or identity policies unavailable")?;
    let mut terminate =
        signal(SignalKind::terminate()).map_err(|_| "Signal handler unavailable")?;
    let (drain, mut draining) = watch::channel(false);
    let router = match env::var("AGENTANT_INGEST_ONLY").as_deref() {
        Ok("1") => {
            database
                .ingest_ready()
                .await
                .map_err(|_| "Import schema or role not ready")?;
            if env::var("AGENTANT_INDEX_OFF").as_deref() != Ok("1") {
                tokio::spawn(publish(database.clone(), draining.clone()));
            }
            http::ingest_router(database)
        }
        Err(env::VarError::NotPresent) | Ok("0") => {
            database.ready().await.map_err(|_| "Schema not ready")?;
            database
                .require_deployment(login.deployment())
                .await
                .map_err(|_| "Database deployment and login modes differ")?;
            let intranet = matches!(login, LoginMode::Intranet(_));
            tokio::spawn(workflow_clock(database.clone(), draining.clone()));
            login.attach(http::router(
                database,
                draining.clone(),
                intranet,
                group_key,
            ))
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
