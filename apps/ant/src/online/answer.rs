//! Only E08 can send an answer. In particular, never fall back to ordinary
//! send_message when automation is disabled, revoked, stopped or over quota.

use std::{
    num::NonZeroU64,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ant_client::{Change, Client, Delivery, DeliveryState, Error, Resource, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::{Instant, sleep};
use uuid::Uuid;

use super::{MAX_PAGES, Mailbox};

pub(super) enum Outcome {
    Answered,
    Recovered,
    Skip,
}

#[derive(Deserialize)]
struct Lease {
    operation_id: Uuid,
    lease_epoch: NonZeroU64,
    expires_at: u64,
}

impl Lease {
    fn live(&self) -> bool {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .is_ok_and(|now| now.as_secs() < self.expires_at)
    }
}

// Retry only the *same* receipt-backed request on a lost response. A fresh
// lease generation is a separate decision, never a way to retry a submission.
async fn write(
    client: &Client,
    group: &str,
    action: Change<'_>,
    key: &str,
    body: Value,
) -> Result<Value> {
    let mut delay = 1;
    loop {
        match client.change(group, action, key, Some(&body), None).await {
            Err(Error::OutcomeUnknown) if delay <= 2 => {
                sleep(Duration::from_secs(delay)).await;
                delay *= 2;
            }
            result => return result,
        }
    }
}

impl Mailbox<'_> {
    pub(super) async fn handle(
        &mut self,
        client: &Client,
        d: &Delivery,
        text: &str,
        retry: bool,
    ) -> Result<Outcome> {
        let group = &self.policy.group_id;
        let id = d.delivery_id.to_string();
        let key = format!("online.v1.{id}.answer");
        // reply_to may be redacted. A follow-up with no explicit parent is
        // also ineligible unless this is the first visible thread entry.
        let thread = client
            .read(
                group,
                Resource::Thread(&d.thread_id.to_string(), None),
                None,
            )
            .await?;
        let first = &thread["messages"][0];
        if first["delivery_id"] != id || first["message_id"] != d.message_id.to_string() {
            return Ok(Outcome::Skip);
        }
        drop(thread);

        // The lease intent binds the session. The answer key deliberately
        // survives both session rotation and a replay-safe takeover.
        for attempt in 1..=3 {
            let lease_key = format!("online.v1.{id}.lease.{}.{attempt}", self.session);
            let result = write(client, group, Change::Lease(&id), &lease_key, json!({})).await;
            let grant = match result {
                Ok(grant) => grant,
                Err(Error::Http {
                    status: 409 | 410, ..
                }) => {
                    // After commit, even an identical lease replay is fenced.
                    // STOP/expired authority instead returns 403, never here.
                    if client
                        .resolve_action(
                            group,
                            "mail_process",
                            &format!("deliveries/{id}/processing"),
                            &key,
                        )
                        .await?
                    {
                        if !self.confirm_answer(client, d, text).await? {
                            return Ok(Outcome::Skip);
                        }
                        self.complete(client, d).await?;
                        return Ok(Outcome::Recovered);
                    }
                    // Only a confirmed, now unusable lease can advance to a
                    // new key. The server checks expiry and replay_safe.
                    if !client
                        .resolve_action(
                            group,
                            "mail_lease",
                            &format!("deliveries/{id}/lease"),
                            &lease_key,
                        )
                        .await?
                    {
                        return Ok(Outcome::Skip);
                    }
                    continue;
                }
                Err(error) => return Err(error),
            };
            if grant["status"] != "leased" {
                return Err(Error::OutcomeUnknown); // uncertain: human review, no retry
            }
            let lease: Lease = serde_json::from_value(grant).map_err(|_| Error::Protocol)?;
            if !lease.live() {
                return Ok(Outcome::Skip);
            }
            let question = client
                .read(
                    group,
                    Resource::Processing(&id, lease.operation_id, lease.lease_epoch),
                    None,
                )
                .await?;
            if question.get("evidence").is_some() {
                return Err(Error::InvalidInput(
                    "online requires a mail approval without evidence",
                ));
            }
            if question
                != json!({"delivery_id":d.delivery_id,"message_id":d.message_id,
                "thread_id":d.thread_id,"type":"question","body":d.body})
            {
                return Err(Error::Protocol);
            }
            if !lease.live() {
                return Ok(Outcome::Skip);
            }
            if !retry {
                self.attempts.push_back((Instant::now(), d.delivery_id));
            }
            let answer = json!({"action":"answer","operation_id":lease.operation_id,
                                "lease_epoch":lease.lease_epoch,"body":text});
            let result = write(client, group, Change::Process(&id), &key, answer).await?;
            if result["status"] != "answered"
                || result["lease_epoch"] != lease.lease_epoch.get()
                || result["thread_id"] != d.thread_id.to_string()
                || !result["message_id"].as_str().is_some_and(|s| {
                    Uuid::parse_str(s).is_ok_and(|m| !m.is_nil() && m != d.message_id)
                })
            {
                return Err(Error::OutcomeUnknown);
            }
            self.complete(client, d).await?;
            return Ok(Outcome::Answered);
        }
        Ok(Outcome::Skip)
    }

    // resolve_action reports only "committed". It is not proof the operation
    // was an answer, or that the current policy still permits that answer.
    async fn confirm_answer(&self, client: &Client, d: &Delivery, text: &str) -> Result<bool> {
        let thread = d.thread_id.to_string();
        let parent = d.message_id.to_string();
        let target = json!({"kind":"agent","id":d.from_agent_id});
        let mut after: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let page = client
                .read(
                    &self.policy.group_id,
                    Resource::Thread(&thread, after.as_deref()),
                    None,
                )
                .await?;
            let entries = page["messages"].as_array().ok_or(Error::Protocol)?;
            if entries.iter().any(|row| {
                row["type"] == "answer"
                    && row["from_agent_id"] == self.policy.agent_id
                    && row["target"] == target
                    && row["thread_id"] == thread
                    && row["reply_to"] == parent
                    && row["body"] == text
                    && row.get("task_id").is_none()
                    && row["asset_refs"].as_array().is_some_and(Vec::is_empty)
                    && row["context_refs"].as_array().is_some_and(Vec::is_empty)
            }) {
                return Ok(true);
            }
            match page.get("next_cursor") {
                Some(Value::Null) => return Ok(false),
                Some(Value::String(cursor))
                    if Uuid::parse_str(cursor).is_ok() && after.as_ref() != Some(cursor) =>
                {
                    after = Some(cursor.clone());
                }
                _ => return Err(Error::Protocol),
            }
        }
        Ok(false)
    }

    // No receipt is advanced until a durable answer has been proved. Resume
    // from the pending state; another device can have advanced it meanwhile.
    async fn complete(&self, client: &Client, d: &Delivery) -> Result<()> {
        let id = d.delivery_id.to_string();
        let mut state = d.state.ok_or(Error::Protocol)?;
        loop {
            let next = match state {
                DeliveryState::Queued => "received",
                DeliveryState::Received => "read",
                DeliveryState::Read => "done",
                DeliveryState::Done => return Ok(()),
                _ => return Err(Error::Protocol),
            };
            let result = write(
                client,
                &self.policy.group_id,
                Change::Receipt(&id),
                &format!("online.v1.{id}.{next}"),
                json!({"state":next}),
            )
            .await?;
            if result["message_id"] != d.message_id.to_string() {
                return Err(Error::OutcomeUnknown);
            }
            // Change::Receipt accepts only this state or a later one.
            state = serde_json::from_value(result["state"].clone()).map_err(|_| Error::Protocol)?;
        }
    }
}
