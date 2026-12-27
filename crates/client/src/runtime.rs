//! Native workflow runtime. A delegated bearer lives only in a service-bound
//! handle; it is never returned as a general Agent client or used for discovery.

use reqwest::{Method, StatusCode};
use serde_json::json;
use uuid::Uuid;

use crate::{Client, Error, Grant, Result, echoes, validate_segments};

mod types;
pub use types::*;

#[cfg(test)]
mod tests;

fn grant_token(token: &str) -> bool {
    token.strip_prefix("aart_").is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

impl Client {
    pub async fn runtime(&self, group: &str, service: Uuid) -> Result<RuntimeClient> {
        RuntimeClient::connect(self.clone(), group, service, false).await
    }

    /// Start from an anonymous origin, never from a login or Agent session.
    pub async fn delegated_runtime(
        &self,
        group: &str,
        service: Uuid,
        token: &str,
    ) -> Result<RuntimeClient> {
        if self.bearer.is_some() || self.owner_proof.is_some() || !grant_token(token) {
            return Err(Error::Authentication);
        }
        RuntimeClient::connect(self.with_token(token)?, group, service, true).await
    }

    pub async fn runtime_grant(
        &self,
        group: &str,
        key: &str,
        policy: GrantPolicy,
        owner: Option<&Client>,
    ) -> Result<Grant<GrantInfo>> {
        policy.validate()?;
        let scoped = self.scoped(true, owner)?;
        let req = scoped.post(&["groups", group, "runtime", "grants"], key, &policy)?;
        self.capabilities().await?.require("workflows")?;
        scoped
            .write(req, StatusCode::OK, |grant: &Grant<GrantInfo>| {
                grant.metadata.service_id == policy.service_id
                    && grant.metadata.max_calls == policy.max_calls
                    && grant.metadata.expires_at > 0
                    && grant.token().is_none_or(|t| {
                        grant_token(t)
                            && !scoped.reflects_credential(&t)
                            && !echoes(&grant.metadata, t)
                    })
            })
            .await
    }

    pub async fn runtime_revoke(
        &self,
        group: &str,
        grant: Uuid,
        key: &str,
        owner: Option<&Client>,
    ) -> Result<Revoked> {
        let scoped = self.scoped(true, owner)?;
        let req = scoped.keyed(
            Method::DELETE,
            &["groups", group, "runtime", "grants", &grant.to_string()],
            key,
        )?;
        self.capabilities().await?.require("workflows")?;
        scoped
            .write(req, StatusCode::OK, |r: &Revoked| {
                r.grant_id == grant && r.status == "revoked"
            })
            .await
    }

    pub async fn runtime_grants(&self, group: &str, owner: Option<&Client>) -> Result<Grants> {
        let scoped = self.scoped(true, owner)?;
        let req = scoped.request(Method::GET, &["groups", group, "runtime", "grants"])?;
        self.capabilities().await?.require("workflows")?;
        let list: Grants = scoped.json(req, StatusCode::OK).await?;
        if list.grants.len() > 100
            || list.grants.iter().any(|g| {
                !(1..=1000).contains(&g.grant.max_calls) || g.used_calls > g.grant.max_calls
            })
        {
            return Err(Error::Protocol);
        }
        Ok(list)
    }
}

/// Exactly four routes, pinned for the lifetime of this handle. No mailbox,
/// generic URL, credential accessor, or implicit write retries.
pub struct RuntimeClient {
    client: Client,
    group: String,
    service: Uuid,
    delegated: bool,
}

impl RuntimeClient {
    async fn connect(client: Client, group: &str, service: Uuid, delegated: bool) -> Result<Self> {
        validate_segments(&[group])?;
        if client.bearer.is_none() || client.owner_proof.is_some() {
            return Err(Error::Authentication);
        }
        client.capabilities().await?.require("workflows")?;
        Ok(Self {
            client,
            group: group.to_owned(),
            service,
            delegated,
        })
    }

    pub fn service_id(&self) -> Uuid {
        self.service
    }

    pub async fn heartbeat(&self, key: &str, accepting: bool, load: u8) -> Result<Heartbeat> {
        if load > 100 {
            return Err(Error::InvalidInput("load must be 0..100"));
        }
        let req = self.client.post(
            &[
                "groups",
                &self.group,
                "runtime",
                &self.service.to_string(),
                "heartbeat",
            ],
            key,
            &json!({"accepting": accepting, "load": load}),
        )?;
        self.client
            .write(req, StatusCode::OK, |r: &Heartbeat| {
                r.service_id == self.service
            })
            .await
    }

    pub async fn queue(&self, after: Option<Uuid>) -> Result<Queue> {
        let mut req = self.client.request(
            Method::GET,
            &[
                "groups",
                &self.group,
                "runtime",
                &self.service.to_string(),
                "requests",
            ],
        )?;
        if let Some(after) = after {
            req = req.query(&[("after", after)]);
        }
        let page: Queue = self.client.json(req, StatusCode::OK).await?;
        let mut previous = after;
        if page.requests.len() > 50
            || page
                .next_cursor
                .is_some_and(|next| page.requests.last().is_none_or(|r| r.request_id != next))
            || page.requests.iter().any(|r| {
                let prior = previous.replace(r.request_id);
                r.service_id != self.service
                    || prior.is_some_and(|id| id >= r.request_id)
                    || !matches!(r.status.as_str(), "pending" | "uncertain")
                    || self.delegated && r.mode != Mode::Delegated
            })
        {
            return Err(Error::Protocol);
        }
        Ok(page)
    }

    pub async fn show(&self, request: Uuid) -> Result<Details> {
        let req = self.client.request(
            Method::GET,
            &[
                "groups",
                &self.group,
                "runtime",
                &self.service.to_string(),
                "requests",
                &request.to_string(),
            ],
        )?;
        let details: Details = self.client.json(req, StatusCode::OK).await?;
        if details.request.service_id != self.service
            || details.request.request_id != request
            || !valid_fields(&details.input)
            || details
                .output
                .as_ref()
                .is_some_and(|fields| !valid_fields(fields))
            || !safe_payload(&json!(details))
            || self.delegated && details.request.mode != Mode::Delegated
        {
            return Err(Error::Protocol);
        }
        Ok(details)
    }

    /// Also used to preflight the local answer map before taking any lease.
    pub fn check_action(&self, action: &Action) -> Result<()> {
        action.validate()?;
        if self.client.reflects_credential(action) {
            return Err(Error::InvalidInput(
                "unexpected credential in runtime action",
            ));
        }
        Ok(())
    }

    pub async fn act(
        &self,
        request: Uuid,
        key: &str,
        action: &Action,
        owner: Option<&Client>,
    ) -> Result<Receipt> {
        self.check_action(action)?;
        let requires_owner = match action {
            Action::Correction { .. } | Action::Takeover {} => true,
            // Only an explicit interactive acceptance may carry Owner proof.
            // The server checks the service mode in the acceptance transaction.
            Action::Accept {} => owner.is_some(),
            _ => false,
        };
        if self.delegated && requires_owner {
            return Err(Error::OwnerRequired);
        }
        let scoped = self.client.scoped(requires_owner, owner)?;
        if scoped.reflects_credential(action) {
            return Err(Error::InvalidInput(
                "unexpected credential in runtime action",
            ));
        }
        let req = scoped.post(
            &[
                "groups",
                &self.group,
                "runtime",
                &self.service.to_string(),
                "requests",
                &request.to_string(),
            ],
            key,
            action,
        )?;
        scoped
            .write(req, StatusCode::OK, |receipt: &Receipt| {
                receipt.request_id == request && action.accepts(receipt)
            })
            .await
    }
}
