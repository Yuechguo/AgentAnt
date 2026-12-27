use super::{Account, Database, Error, Hash, Result, SessionKey, Tx, db_error};
use ant_application::identifier;
use sqlx::postgres::PgConnectOptions;

impl Database {
    /// This build has no TLS PostgreSQL driver. Keep the DB hop on a private
    /// Unix socket and set the realm on *every* SQLx connection, not one lease.
    pub async fn connect_federated(url: &str, issuer: &str) -> Result<Self> {
        let options: PgConnectOptions = url.parse().map_err(db_error)?;
        if !options.get_socket().is_some_and(|p| p.is_absolute()) {
            return Err(Error::Invalid);
        }
        let db = Self::connect_with(options.options([("agentant.issuer", issuer)])).await?;
        let ready: bool = sqlx::query_scalar(
            "SELECT current_setting('agentant.issuer',true) IS NOT DISTINCT FROM $1::text
                AND row_security_active('public.federated_subjects')
                AND row_security_active('public.owner_logins')
                AND row_security_active('public.sessions')
                AND row_security_active('public.runtime_grants')
                AND row_security_active('public.workflow_triggers')
                AND has_table_privilege('public.federated_subjects','SELECT')
                AND has_column_privilege('public.federated_subjects','revoked_at','UPDATE')
                AND EXISTS (SELECT FROM pg_policy WHERE polrelid='public.owner_logins'::regclass
                             AND polname='login_realm' AND NOT polpermissive)
                AND EXISTS (SELECT FROM pg_policy WHERE polrelid='public.sessions'::regclass
                             AND polname='session_realm' AND NOT polpermissive)",
        )
        .bind(issuer)
        .fetch_one(&db.0)
        .await
        .map_err(db_error)?;
        if !ready {
            return Err(Error::Unavailable);
        }
        Ok(db)
    }

    /// Reject known proofs and local credentials before the IdP call. No
    /// connection or account lock spans an external authentication request.
    pub async fn is_local_credential(&self, key: &SessionKey) -> Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM login_proofs WHERE token_hash=$1)
                 OR EXISTS (SELECT FROM owner_logins WHERE token_hash=$1)
                 OR EXISTS (SELECT FROM sessions WHERE token_hash=$1)",
        )
        .bind(key.digest())
        .fetch_one(&self.0)
        .await
        .map_err(db_error)
    }
}

pub(super) async fn lock_subject(
    tx: &mut Tx,
    issuer: &str,
    subject: Hash,
    expires_at: i64,
) -> Result<Account> {
    // The clock comparison must happen after any wait for the Owner lock.
    let account = sqlx::query_as::<_, Account>(
        "WITH locked AS MATERIALIZED (
            SELECT p.workspace_id,p.owner_id,f.mapping_id
              FROM federated_subjects f JOIN people p USING (workspace_id,owner_id)
             WHERE f.issuer=$1 AND f.issuer=current_setting('agentant.issuer',true)
               AND f.subject_hash=$2 AND f.revoked_at IS NULL AND p.active
             FOR NO KEY UPDATE OF p FOR SHARE OF f
         )
         SELECT workspace_id,owner_id,mapping_id AS federation_id,
                NULL::uuid AS login_id,NULL::text AS device_id,$3::bigint AS expires_at
           FROM locked WHERE $3::bigint>extract(epoch FROM clock_timestamp())",
    )
    .bind(issuer)
    .bind(subject.as_slice())
    .bind(expires_at)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Unauthenticated)?;
    if !identifier(&account.workspace_id) || !identifier(&account.owner_id) {
        return Err(Error::Unauthenticated);
    }
    Ok(account)
}
