//! One-shot initialization for a dedicated AgentAnt PostgreSQL cluster.
//! Never run lab_migrate (it exercises undo) against a persistent volume.

use ant_postgres::MIGRATOR;
use sqlx::{ConnectOptions, Connection, PgConnection, postgres::PgConnectOptions};
use std::{env, error::Error, path::PathBuf};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let mode = env::var("AGENTANT_DEPLOYMENT")?;
    let socket = PathBuf::from(env::var_os("AGENTANT_PG_SOCKET").ok_or("Missing PG socket")?);
    if !matches!(mode.as_str(), "local" | "enterprise" | "intranet") || !socket.is_absolute() {
        return Err(
            "Expected local, enterprise or intranet and an absolute PG socket directory".into(),
        );
    }
    let options = PgConnectOptions::new_without_pgpass()
        .socket(socket)
        .port(5432)
        .username("postgres")
        .database("agentant")
        .options([("lock_timeout", "30000"), ("search_path", "public")])
        .disable_statement_logging();
    let mut db = PgConnection::connect_with(&options).await?;
    let mut tx = db.begin().await?;
    // Serialize the entire bootstrap, including both migration histories and the first seed.
    sqlx::query("SELECT pg_advisory_xact_lock(1337, 8787)")
        .execute(&mut *tx)
        .await?;
    let (compatible, fresh) = sqlx::query_as::<_, (bool, bool)>(
        "SELECT current_setting('server_version_num')::int / 10000 = 16
                    AND current_database()='agentant' AND inet_server_addr() IS NULL,
                NOT EXISTS (SELECT FROM pg_class WHERE relnamespace='public'::regnamespace)",
    )
    .fetch_one(&mut *tx)
    .await?;
    if !compatible {
        return Err("Expected the dedicated PostgreSQL 16 Unix socket".into());
    }
    if fresh {
        // Never widen or rewrite an existing installation's deployment marker.
        sqlx::query(
            "CREATE TABLE agentant_deployment (
                singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
                mode text NOT NULL CHECK (mode IN ('local','enterprise','intranet')))",
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO agentant_deployment(mode) VALUES ($1)")
            .bind(&mode)
            .execute(&mut *tx)
            .await?;
    } else {
        // A missing marker is an error too: never adopt an unrelated or disposable database.
        let installed: String = sqlx::query_scalar("SELECT mode FROM agentant_deployment")
            .fetch_one(&mut *tx)
            .await?;
        if installed != mode {
            return Err(
                "Deployment mode mismatch: use separate local, enterprise and intranet volumes"
                    .into(),
            );
        }
    }

    MIGRATOR.run(&mut *tx).await?;
    // Permissions refer to the final schema. Keep an independent, checksummed history
    // so upgrades never re-create roles or silently ignore a changed policy.
    let mut grants = sqlx::migrate!("../../db/grants");
    grants.dangerous_set_table_name("_agentant_grants");
    grants.run(&mut *tx).await?;
    if fresh && mode == "local" {
        sqlx::raw_sql(include_str!("../../../../deploy/compose/local.sql"))
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    println!("AgentAnt {mode}: schema and grants ready");
    Ok(())
}
