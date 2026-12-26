//! Synchronous AgentConnector port over the same authenticated async client.
//! The opaque subject is a verified session ID (not a caller-chosen Agent ID).

use std::{future::Future, thread, time::Duration};

use ant_ports::{self as port, Adapter, AdapterInfo, AgentConnector, Call, Capability};
use serde_json::json;
use uuid::Uuid;

use crate::{Client, Error, MessageType, Receipt, Result, SendMessage, SessionInfo, Target};

const MAIL: &[Capability] = &[
    Capability::ResolveIdentity,
    Capability::Send,
    Capability::Receive,
];
const WORK: &[Capability] = &[
    Capability::ResolveIdentity,
    Capability::Send,
    Capability::Receive,
    Capability::DiscoverWork,
    Capability::Recover,
];

pub struct ProxyConnector {
    client: Client,
    subject: String,
    group: String,
    view_id: Uuid,
    capabilities: &'static [Capability],
}

fn map_error(error: Error) -> port::Error {
    match error {
        Error::Authentication
        | Error::OwnerRequired
        | Error::SkillLockRequired
        | Error::Http {
            status: 401 | 403 | 404,
            ..
        } => port::Error::Denied,
        Error::Timeout => port::Error::DeadlineExceeded,
        Error::InvalidInput(_)
        | Error::Http {
            status: 400 | 422, ..
        } => port::Error::InvalidManifest,
        Error::Http {
            status: 413 | 429, ..
        } => port::Error::LimitExceeded,
        Error::ResyncRequired
        | Error::Http {
            status: 409 | 410 | 412,
            ..
        } => port::Error::StaleBatch,
        Error::Protocol => port::Error::Integrity,
        _ => port::Error::Unavailable,
    }
}

impl ProxyConnector {
    pub async fn connect(client: Client) -> Result<Self> {
        let capabilities = client.capabilities().await?;
        capabilities.require("direct_messages")?;
        capabilities.require("inbox")?;
        let identity = client.session_info().await?;
        Ok(Self {
            client,
            subject: identity.session_id.to_string(),
            group: identity.group_id,
            view_id: identity.view_id,
            capabilities: if capabilities.supports("tasks") && capabilities.supports("bootstrap") {
                WORK
            } else if capabilities.supports("tasks") {
                &WORK[..4]
            } else {
                MAIL
            },
        })
    }

    pub fn subject(&self) -> &str {
        &self.subject
    }

    pub fn group(&self) -> &str {
        &self.group
    }

    /// Use for `recover`; a task inbox cursor or event ID is not a view ID.
    pub fn view_id(&self) -> Uuid {
        self.view_id
    }

    fn run<T, F>(
        &self,
        call: &Call<'_>,
        capability: Capability,
        operation: impl FnOnce(Client, SessionInfo) -> F + Send,
    ) -> port::Result<T>
    where
        T: Send,
        F: Future<Output = Result<T>>,
    {
        call.check()?;
        if call.group_id != self.group || call.subject != self.subject {
            return Err(port::Error::Denied);
        }
        self.info().require(&[capability])?;
        // The port is synchronous. Do not nest runtimes or borrow a connection
        // from the blocked caller's reactor. Cancellation drops the request;
        // a possibly committed send must be resolved with its original key.
        thread::scope(|s| {
            let worker = thread::Builder::new().spawn_scoped(s, move || {
                let runtime = tokio::runtime::Builder::new_current_thread().enable_all()
                    .build().map_err(|_| port::Error::Unavailable)?;
                runtime.block_on(async {
                    let request = async {
                        let client = Client::new(self.client.origin(), self.client.token()).map_err(map_error)?;
                        let identity = client.session_info().await.map_err(map_error)?;
                        if identity.group_id != self.group || identity.session_id.to_string() != self.subject
                            || identity.view_id != self.view_id {
                            return Err(port::Error::Denied);
                        }
                        call.check()?;
                        operation(client, identity).await.map_err(map_error)
                    };
                    tokio::pin!(request);
                    loop {
                        call.check()?;
                        let remaining = call.deadline.saturating_duration_since(std::time::Instant::now());
                        tokio::select! {
                            result = &mut request => { call.check()?; return result; }
                            _ = tokio::time::sleep(remaining.min(Duration::from_millis(20))) => {}
                        }
                    }
                })
            }).map_err(|_| port::Error::Unavailable)?;
            worker.join().map_err(|_| port::Error::Unavailable)?
        })
    }
}

impl Adapter for ProxyConnector {
    fn info(&self) -> AdapterInfo {
        AdapterInfo {
            interface_version: port::INTERFACE_VERSION,
            capabilities: self.capabilities,
            max_items: 50,
            max_bytes_per_item: 65536,
        }
    }
}

impl AgentConnector for ProxyConnector {
    fn resolve(&self, call: &Call<'_>) -> port::Result<port::AgentIdentity> {
        self.run(call, Capability::ResolveIdentity, |_, me| async move {
            Ok(port::AgentIdentity {
                owner_id: me.owner_id,
                agent_id: me.agent_id,
                client_capabilities: self.capabilities.to_vec(),
            })
        })
    }

    fn discover_work(&self, call: &Call<'_>) -> port::Result<Vec<String>> {
        self.run(call, Capability::DiscoverWork, |client, me| async move {
            client
                .tasks(&me.group_id)
                .await?
                .iter()
                .map(|task| {
                    task["task_id"]
                        .as_str()
                        .map(str::to_owned)
                        .ok_or(Error::Protocol)
                })
                .collect()
        })
    }

    fn send(
        &self,
        call: &Call<'_>,
        recipient: &str,
        key: &str,
        body: &str,
    ) -> port::Result<String> {
        self.run(call, Capability::Send, |client, me| async move {
            let mail = SendMessage {
                target: Target::Agent {
                    id: recipient.to_owned(),
                },
                kind: MessageType::Info,
                body: body.to_owned(),
                task_id: None,
                thread_id: None,
                reply_to: None,
                asset_refs: vec![],
                context_refs: vec![],
            };
            match client.send_message(&me.group_id, key, &mail).await? {
                Receipt::Accepted { message_id, .. } => Ok(message_id.to_string()),
                _ => Err(Error::Protocol),
            }
        })
    }

    fn receive(
        &self,
        call: &Call<'_>,
        cursor: &str,
    ) -> port::Result<(Vec<port::Delivery>, String)> {
        self.run(call, Capability::Receive, |client, me| async move {
            let after = if cursor.is_empty() {
                None
            } else {
                Some(Uuid::parse_str(cursor).map_err(|_| Error::ResyncRequired)?)
            };
            let page = client.inbox(&me.group_id, after).await?;
            let deliveries = page
                .deliveries
                .into_iter()
                .map(|d| port::Delivery {
                    delivery_id: d.delivery_id.to_string(),
                    message_id: d.message_id.to_string(),
                    body: d.body,
                })
                .collect();
            Ok((
                deliveries,
                page.next_cursor.map(|c| c.to_string()).unwrap_or_default(),
            ))
        })
    }

    fn recover(&self, call: &Call<'_>, view_id: &str) -> port::Result<String> {
        self.run(call, Capability::Recover, |client, me| async move {
            if Uuid::parse_str(view_id).ok() != Some(me.view_id) {
                return Err(Error::ResyncRequired);
            }
            let tasks = client.tasks(&me.group_id).await?;
            let [one] = tasks.as_slice() else {
                let ids: Vec<_> = tasks.iter().map(|t| &t["task_id"]).collect();
                return Ok(json!({"status":"selection_required","options":ids}).to_string());
            };
            let task = one["task_id"].as_str().ok_or(Error::Protocol)?;
            let snapshot = client.bootstrap(&me.group_id, task).await?;
            if snapshot["view_id"] != me.view_id.to_string() {
                return Err(Error::ResyncRequired);
            }
            Ok(snapshot.to_string())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::atomic::{AtomicBool, Ordering},
        time::Instant,
    };

    #[test]
    fn connector_rejects_cross_session_missing_capability_and_cancelled_calls_offline() {
        let adapter = ProxyConnector {
            client: Client::new(crate::DEFAULT_URL, None).unwrap(),
            subject: "session".into(),
            group: "g".into(),
            view_id: Uuid::nil(),
            capabilities: MAIL,
        };
        let cancel = AtomicBool::new(false);
        let call = Call {
            group_id: "g",
            subject: adapter.subject(),
            deadline: Instant::now() + Duration::from_secs(1),
            cancelled: &cancel,
        };
        assert_eq!(
            adapter.wake(&call, "event"),
            Err(port::Error::Unsupported(Capability::Wake))
        );
        assert_eq!(
            adapter.discover_work(&call),
            Err(port::Error::Unsupported(Capability::DiscoverWork))
        );
        for wrong in [
            Call {
                subject: "a",
                ..call
            },
            Call {
                group_id: "other",
                ..call
            },
        ] {
            assert_eq!(
                adapter.send(&wrong, "a", "key", "text"),
                Err(port::Error::Denied)
            );
        }
        assert_eq!(
            adapter.send(
                &Call {
                    deadline: Instant::now(),
                    ..call
                },
                "a",
                "key",
                "text"
            ),
            Err(port::Error::DeadlineExceeded)
        );
        cancel.store(true, Ordering::Release);
        assert_eq!(
            adapter.send(&call, "a", "key", "text"),
            Err(port::Error::Cancelled)
        );
    }
}
