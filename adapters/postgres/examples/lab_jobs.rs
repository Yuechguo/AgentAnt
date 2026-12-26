//! One JSON line per synthetic operation. No URL, network listener or external
//! worker. A lab can kill this process between acknowledgements and restart it.

mod lab;

use ant_postgres::jobs::{self, Error, Failure, Lease, Phase};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{ConnectOptions, Connection, PgConnection, Postgres, Transaction};
use std::io::{BufRead, Read, Write};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Enqueue {
        run_id: Uuid,
        digests: Vec<String>,
    },
    Progress {
        run_id: Uuid,
    },
    Claim {
        phase: Phase,
        holder: Uuid,
    },
    Renew {
        lease: Lease,
    },
    Put {
        lease: Lease,
        batch_no: i32,
        digest: String,
        content: String,
    },
    Complete {
        lease: Lease,
        batch_count: i32,
        manifest_digest: String,
    },
    Publish {
        lease: Lease,
        resource_id: Uuid,
    },
    Fail {
        lease: Lease,
        category: Failure,
    },
    Cancel {
        run_id: Uuid,
    },
    Reconcile {},
}

async fn execute(db: &mut PgConnection, line: &str) -> jobs::Result<Value> {
    let command = serde_json::from_str(line).map_err(|_| Error::Invalid)?;
    // Await rollback on rejection too: a dropped SQLx transaction only queues
    // it, and the next input line may never arrive to flush the connection.
    db.transaction(|tx| Box::pin(apply(tx, command))).await
}

async fn apply(tx: &mut Transaction<'_, Postgres>, command: Command) -> jobs::Result<Value> {
    Ok(match command {
        Command::Enqueue { run_id, digests } => {
            json!(jobs::enqueue(tx, run_id, &digests).await?)
        }
        Command::Progress { run_id } => json!(jobs::progress(tx, run_id).await?),
        Command::Claim { phase, holder } => json!(jobs::claim(tx, phase, holder).await?),
        Command::Renew { lease } => json!({"expires_at_us": jobs::renew(tx, lease).await?}),
        Command::Put {
            lease,
            batch_no,
            digest,
            content,
        } => json!(jobs::put_batch(tx, lease, batch_no, &digest, content.as_bytes()).await?),
        Command::Complete {
            lease,
            batch_count,
            manifest_digest,
        } => {
            jobs::complete(tx, lease, batch_count, &manifest_digest).await?;
            json!({"staged": true})
        }
        Command::Publish { lease, resource_id } => {
            json!({"result_id": jobs::publish(tx, lease, resource_id).await?})
        }
        Command::Fail { lease, category } => json!(jobs::fail(tx, lease, category).await?),
        Command::Cancel { run_id } => json!(jobs::cancel(tx, run_id).await?),
        Command::Reconcile {} => json!(jobs::reconcile(tx).await?),
    })
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), &'static str> {
    let options = lab::options("ant_jobs")?
        .options([("statement_timeout", "4000"), ("lock_timeout", "2000")])
        .disable_statement_logging();
    let mut db = PgConnection::connect_with(&options)
        .await
        .map_err(|_| "Lab database unavailable")?;
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    const MAX_FRAME: u64 = 2 * 1024 * 1024;
    loop {
        let mut line = String::new();
        let len = (&mut input)
            .take(MAX_FRAME + 1)
            .read_line(&mut line)
            .map_err(|_| "Invalid frame")?;
        if len == 0 {
            return Ok(());
        }
        if len as u64 > MAX_FRAME {
            return Err("Frame too large");
        }
        let reply = match execute(&mut db, &line).await {
            Ok(value) => json!({"ok":value}),
            Err(error) => json!({"error":error}),
        };
        writeln!(output, "{reply}")
            .and_then(|()| output.flush())
            .map_err(|_| "Output closed")?;
    }
}
