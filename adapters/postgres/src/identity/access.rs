//! Opt-in intranet self-service realm. Device approval is not an Owner login
//! exchange: only a single active Agent binding can ever be redeemed.

mod devices;
mod listener;
mod passwords;

use super::{Account, Database, Error, Hash, Result, Tx, db_error};
pub use devices::{Decision, Device, DeviceReview, DeviceSession, Poll, Ticket};
pub use listener::ListenerRule;
pub use passwords::SignIn;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::postgres::PgConnectOptions;
use uuid::Uuid;

const REALM: &str = "intranet";

impl Database {
    pub async fn connect_intranet(url: &str, group_key: bool) -> Result<Self> {
        let options: PgConnectOptions = url.parse().map_err(db_error)?;
        if !options.get_socket().is_some_and(|p| p.is_absolute()) {
            return Err(Error::Invalid);
        }
        let db = Self::connect_with(options.options([
            ("agentant.intranet", "on"),
            (
                "agentant.group_key_join",
                if group_key { "on" } else { "off" },
            ),
        ]))
        .await?;
        let restricted: bool = sqlx::query_scalar(
            "SELECT current_user='ant_proxy' AND current_setting('agentant.intranet',true)='on'
                AND current_setting('agentant.issuer',true) IS NULL
                AND row_security_active('public.people')
                AND row_security_active('public.intranet_passwords')
                AND row_security_active('public.intranet_devices')
                AND row_security_active('public.owner_logins')
                AND row_security_active('public.sessions')
                AND has_column_privilege('public.people','owner_id','INSERT')
                AND NOT has_table_privilege('public.login_proofs','SELECT')",
        )
        .fetch_one(&db.0)
        .await
        .map_err(db_error)?;
        if !restricted {
            return Err(Error::Unavailable);
        }
        Ok(db)
    }

    /// Disposable test databases and pre-existing standalone enterprise
    /// installations have no installer marker. They cannot opt into signup.
    pub async fn require_deployment(&self, mode: &str) -> Result<()> {
        let marked: bool =
            sqlx::query_scalar("SELECT to_regclass('public.agentant_deployment') IS NOT NULL")
                .fetch_one(&self.0)
                .await
                .map_err(db_error)?;
        let matches = if marked {
            sqlx::query_scalar("SELECT mode=$1 FROM public.agentant_deployment")
                .bind(mode)
                .fetch_one(&self.0)
                .await
                .map_err(db_error)?
        } else {
            matches!(mode, "local" | "enterprise")
        };
        matches.then_some(()).ok_or(Error::Unavailable)
    }

    // Take an admission slot before spending CPU or allocating a challenge.
    // Commit it independently: a failed authentication must count too.
    async fn admit_enrollment(&self, bucket: i32, limit: i32) -> Result<()> {
        sqlx::query(
            "INSERT INTO intranet_admission AS a (bucket) VALUES ($1)
             ON CONFLICT (bucket) DO UPDATE SET
                attempts=CASE WHEN a.started_at<=now()-interval '1 minute' THEN 1 ELSE a.attempts+1 END,
                started_at=CASE WHEN a.started_at<=now()-interval '1 minute' THEN now() ELSE a.started_at END
             WHERE a.attempts<$2 OR a.started_at<=now()-interval '1 minute'
             RETURNING bucket",
        )
        .bind(bucket)
        .bind(limit)
        .fetch_optional(&self.0)
        .await
        .map_err(db_error)?
        .ok_or(Error::Limited)?;
        Ok(())
    }
}

impl Account {
    // Caller builds metadata only. In particular, never fingerprint passwords
    // or short codes in the audit trail (not even as an unsalted digest).
    async fn record_access(
        &self,
        tx: &mut Tx,
        action: &str,
        key: Hash,
        request: Uuid,
        metadata: Value,
    ) -> Result<()> {
        let bytes = serde_json::to_vec(&metadata).map_err(|_| Error::Unavailable)?;
        sqlx::query(
            "INSERT INTO identity_events
                (workspace_id,owner_id,action,key_hash,request_hash,request_id,result)
             VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING RETURNING request_id",
        )
        .bind(&self.workspace_id)
        .bind(&self.owner_id)
        .bind(action)
        .bind(key.as_slice())
        .bind(Sha256::digest(bytes).as_slice())
        .bind(request)
        .bind(metadata)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::KeyConflict)?;
        Ok(())
    }
}
