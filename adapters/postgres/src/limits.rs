//! Distributed admission, separate from authorization and business receipts.

use crate::{Database, db_error};
use ant_application::{Error, Result, SessionKey};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub struct RequestBudget {
    pub pool_wait: Duration,
    pub rejected: Option<&'static str>,
    ticket: Option<Uuid>,
}

impl Database {
    /// PostgreSQL resolves the effective binding. No client-supplied scope,
    /// request body or idempotency key enters the quota service.
    pub async fn admit_request(
        &self,
        session: &SessionKey,
        lane: &str,
        request_id: Uuid,
    ) -> Result<RequestBudget> {
        let started = Instant::now();
        let mut conn = self.0.acquire().await.map_err(db_error)?;
        let pool_wait = started.elapsed();
        let outcome: String = sqlx::query_scalar("SELECT public.admit_request($1, $2, $3, $4)")
            .bind(session.digest())
            .bind(session.signer().map(|key| key.as_slice()))
            .bind(lane)
            .bind(request_id)
            .fetch_one(&mut *conn)
            .await
            .map_err(db_error)?;
        // Admission does not authorize "unbound". Besides Owner requests,
        // this includes a retry of a previously committed signed leave.
        // The handler always verifies the binding or the original receipt.
        let rejected = match outcome.as_str() {
            "admitted" | "unbound" => None,
            "group_rate" => Some("group_rate"),
            "agent_rate" => Some("agent_rate"),
            "group_active" => Some("group_active"),
            "agent_active" => Some("agent_active"),
            _ => return Err(Error::Unavailable),
        };
        Ok(RequestBudget {
            pool_wait,
            rejected,
            ticket: (outcome == "admitted").then_some(request_id),
        })
    }
}

impl RequestBudget {
    /// The ticket is a server-generated unique request ID, not a caller's
    /// retry key. A late release cannot free a later attempt's slot.
    pub async fn release(self, db: &Database) -> Result<()> {
        if let Some(ticket) = self.ticket {
            sqlx::query("DELETE FROM public.request_slots WHERE request_id = $1")
                .bind(ticket)
                .execute(&db.0)
                .await
                .map_err(db_error)?;
        }
        Ok(())
    }
}
