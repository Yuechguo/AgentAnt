use super::{Account, Database, Error, Hash, REALM, Result, db_error};
use ant_application::{identifier, identity::Outcome};
use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use uuid::Uuid;
use zeroize::Zeroizing;

// Bound both CPU and Argon2 scratch memory, even if HTTP clients disconnect.
static HASH_SLOTS: Semaphore = Semaphore::const_new(2);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignIn {
    owner_id: String,
    password: String,
    device_id: String,
}

impl SignIn {
    fn valid(&self) -> bool {
        (3..=48).contains(&self.owner_id.len())
            && self.owner_id.as_bytes()[0].is_ascii_lowercase()
            && self
                .owner_id
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
            && (12..=128).contains(&self.password.len())
            && !self.password.trim().is_empty()
            && identifier(&self.device_id)
    }
}

fn hash_or_verify(password: &str, existing: Option<String>) -> Result<String> {
    // RustCrypto's Argon2id v19 default: m=19456 KiB, t=2, p=1, 32-byte hash.
    let algorithm = Argon2::default();
    if let Some(phc) = existing {
        let hash = PasswordHash::new(&phc).map_err(|_| Error::Unavailable)?;
        algorithm
            .verify_password(password.as_bytes(), &hash)
            .map_err(|_| Error::Unauthenticated)?;
        return Ok(phc);
    }
    let salt = SaltString::encode_b64(Uuid::new_v4().as_bytes()).map_err(|_| Error::Unavailable)?;
    algorithm
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|_| Error::Unavailable)
}

impl Database {
    pub async fn password_login(
        &self,
        credentials: SignIn,
        register: bool,
        key: Hash,
        request: Uuid,
    ) -> Result<Outcome> {
        if !credentials.valid() {
            return Err(Error::Invalid);
        }
        let SignIn {
            owner_id,
            device_id,
            password,
        } = credentials;
        let password = Zeroizing::new(password);
        let digest = Sha256::digest(owner_id.as_bytes());
        self.admit_enrollment(u16::from_be_bytes([digest[0], digest[1]]).into(), 10)
            .await?;
        let existing = if register {
            None
        } else {
            sqlx::query_scalar("SELECT password_phc FROM intranet_passwords WHERE owner_id=$1")
                .bind(&owner_id)
                .fetch_optional(&self.0)
                .await
                .map_err(db_error)?
        };
        // Missing accounts still pay the hash cost. No transaction or database
        // connection is held while the blocking worker verifies a password.
        let missing = !register && existing.is_none();
        let permit = HASH_SLOTS.try_acquire().map_err(|_| Error::Limited)?;
        let phc = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            hash_or_verify(&password, existing)
        })
        .await
        .map_err(|_| Error::Unavailable)??;
        if missing {
            return Err(Error::Unauthenticated);
        }

        let mut tx = self.0.begin().await.map_err(db_error)?;
        if register {
            // A collision must not attach a new password to a provisioned
            // identity, even if the two registrations arrived concurrently.
            sqlx::query(
                "INSERT INTO people (workspace_id,owner_id) VALUES ($1,$2)
                 ON CONFLICT DO NOTHING RETURNING owner_id",
            )
            .bind(REALM)
            .bind(&owner_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::IdentityConflict)?;
            sqlx::query("INSERT INTO intranet_passwords (owner_id,password_phc) VALUES ($1,$2)")
                .bind(&owner_id)
                .bind(&phc)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
        }
        let actor = sqlx::query_as::<_,Account>(
            "SELECT p.workspace_id,p.owner_id,NULL::uuid AS login_id,NULL::text AS device_id,
                    NULL::uuid AS federation_id, floor(extract(epoch FROM clock_timestamp()))::bigint+3600 AS expires_at
               FROM people p JOIN intranet_passwords i USING (workspace_id,owner_id)
              WHERE p.workspace_id=$1 AND p.owner_id=$2 AND p.active AND i.password_phc=$3
              FOR NO KEY UPDATE OF p",
        )
        .bind(REALM)
        .bind(owner_id)
        .bind(phc)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::Unauthenticated)?;
        let outcome = actor.issue_login(&mut tx, &device_id).await?;
        let action = if register {
            "intranet_register"
        } else {
            "intranet_login"
        };
        actor
            .record_access(
                &mut tx,
                action,
                key,
                request,
                serde_json::to_value(&outcome.receipt).map_err(|_| Error::Unavailable)?,
            )
            .await?;
        tx.commit().await.map_err(db_error)?;
        Ok(outcome)
    }
}
