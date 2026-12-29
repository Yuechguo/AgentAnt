//! PostgreSQL adapter for the isolated collaboration prototype.

mod commands;
pub mod contexts;
pub mod experts;
pub mod flow;
mod identity;
pub use identity::{access, quick};
pub mod ingest;
pub mod jobs;
pub mod knowledge;
pub mod library;
mod limits;
pub mod models;
mod queries;
pub mod receipts;
pub mod registry;
mod signals;
mod signed;
pub mod tasks;
pub mod workflows;

use ant_application::access::Subject as Principal;
use ant_application::reads::VerifiedView;
use ant_application::{Error, Result, SessionKey};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{ConnectOptions, PgPool, Postgres, Transaction};
use std::time::Duration;
use uuid::Uuid;

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../db/migrations");

#[derive(Clone)]
pub struct Database(PgPool);

impl Database {
    pub async fn connect(url: &str) -> Result<Self> {
        Self::connect_with(url.parse().map_err(db_error)?).await
    }

    pub async fn connect_with(options: PgConnectOptions) -> Result<Self> {
        let options = options
            .options([("statement_timeout", "4000"), ("lock_timeout", "2000")])
            .disable_statement_logging();
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .acquire_timeout(Duration::from_secs(3))
            .connect_with(options)
            .await
            .map_err(db_error)?;
        Ok(Self(pool))
    }

    pub async fn ready(&self) -> Result<()> {
        // Refuse an old schema without granting the notification worker
        // SELECT on identity or mail tables. These names must resolve at parse time.
        sqlx::query(
            "SELECT position, 'public.current_sessions'::regclass,
                    'public.current_bindings'::regclass, 'public.identity_events'::regclass,
                    'public.readable_events'::regclass, 'public.readable_deliveries'::regclass,
                    'public.permitted_deliveries'::regclass, 'public.permitted_events'::regclass,
                    'public.readable_assets'::regclass, 'public.readable_contexts'::regclass,
                    'public.live_registry'::regclass, 'public.workflow_runs'::regclass,
                    'public.runtime_grants'::regclass, 'public.federated_subjects'::regclass,
                    'public.team_join_requests'::regclass, 'public.intranet_devices'::regclass,
                    'public.current_communication_bindings'::regclass,
                    'public.signed_request_nonces'::regclass
               FROM event_outbox LIMIT 0",
        )
        .persistent(false)
        .execute(&self.0)
        .await
        .map_err(db_error)?;
        Ok(())
    }

    async fn authenticated(&self, key: &SessionKey) -> Result<(Tx, VerifiedView)> {
        self.session_view(key, false, false).await
    }

    async fn session_view(
        &self,
        key: &SessionKey,
        support: bool,
        snapshot: bool,
    ) -> Result<(Tx, VerifiedView)> {
        let mut tx = self.0.begin().await.map_err(db_error)?;
        if let Some(fingerprint) = key.signer() {
            if support || snapshot {
                return Err(Error::Forbidden);
            }
            let view = signed::lock_binding(&mut tx, fingerprint).await?;
            return Ok((tx, view));
        }
        if snapshot {
            // A bootstrap must not combine a task from one revision with
            // another revision's assignments, counts or notification position.
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        }
        // Take the group's shared authorization lock before individual binding
        // and session locks. A concurrent removal may have committed while we
        // were waiting: use a fresh READ COMMITTED statement to check the scope.
        let policy_rev = sqlx::query_scalar(
            "SELECT g.policy_rev FROM sessions s JOIN collaboration_groups g USING (workspace_id,group_id)
              WHERE s.token_hash=$1 FOR SHARE OF g",
        )
        .bind(key.digest())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::Unauthenticated)?;
        let (workspace_id, group_id, agent_id, membership_epoch, view_id, owner_id, is_support) =
            sqlx::query_as::<_, (String, String, String, i64, Uuid, String, bool)>(
                "SELECT workspace_id, group_id, agent_id, membership_epoch, a.view_id, a.owner_id,
                     EXISTS (SELECT FROM support_groups sg WHERE
                         (sg.workspace_id,sg.group_id)=(a.workspace_id,a.group_id))
               FROM current_sessions s JOIN current_bindings a
                 USING (workspace_id, group_id, agent_id, membership_epoch)
              WHERE s.token_hash = $1
              FOR SHARE OF s, a",
            )
            .bind(key.digest())
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::Unauthenticated)?;
        if support != is_support {
            return Err(Error::NotFound);
        }
        Ok((
            tx,
            VerifiedView {
                policy_rev,
                subject: Principal {
                    workspace_id,
                    group_id,
                    agent_id,
                    membership_epoch,
                    view_id,
                    owner_id,
                },
            },
        ))
    }
}

type Tx = Transaction<'static, Postgres>;

fn db_error(error: sqlx::Error) -> Error {
    // Database detail strings can contain row data or credentials.
    if let Some(code) = error.as_database_error().and_then(|e| e.code()) {
        eprintln!("PostgreSQL operation failed (SQLSTATE {code})");
    }
    Error::Unavailable
}
