use std::time::Duration;

use ant_client::{DeliveryState, Error, Resource, valid_id};
use clap::Subcommand;
use serde_json::{Value, json};

use crate::{
    CliError, CliResult, emit,
    identity::{Bound, Context},
};

#[derive(Subcommand)]
pub enum Discovery {
    /// Verify the active binding with the service.
    Whoami,
    /// Test protocol, authentication and the SSE handshake; never wait for a message.
    Doctor,
    /// Show work and pending counts without opening any task or marking mail read.
    Status,
    /// Read one consistent handoff snapshot. Never execute, claim, agree or acknowledge.
    Resume {
        #[arg(long)]
        task: Option<String>,
    },
}

impl Discovery {
    pub async fn run(self, ctx: &Context) -> CliResult<u8> {
        let value = match self {
            Self::Whoami => ctx.whoami().await?,
            Self::Doctor => {
                let scope = ctx.bound(None).await?;
                let caps = scope.client.capabilities().await?;
                let mut data = json!({"api_version":caps.api_version, "features":caps.features,
                    "client_version":env!("CARGO_PKG_VERSION"), "server":scope.client.origin(),
                    "agent_id":scope.agent, "group_id":scope.group, "wake":false});
                let groups = scope.client.groups().await?;
                if !matches!(groups.groups.as_slice(), [m] if m.group_id == scope.group && m.agent_id == scope.agent)
                {
                    return Err(Error::Authentication.into());
                }
                let subscription = if caps.supports("events") {
                    match tokio::time::timeout(Duration::from_secs(4), scope.client.watch(None))
                        .await
                    {
                        Ok(Ok(_)) => "connected",
                        Err(_)
                        | Ok(Err(
                            Error::Timeout
                            | Error::Transport
                            | Error::Http {
                                status: 429 | 503, ..
                            },
                        )) => "unavailable",
                        Ok(Err(e)) => return Err(e.into()),
                    }
                } else {
                    "unsupported"
                };
                data["subscription"] = json!(subscription);
                data["next"] = json!(if subscription == "connected" {
                    "watch"
                } else if caps.supports("receipts") {
                    "pending"
                } else {
                    "inbox"
                });
                data
            }
            Self::Status => ctx.bound(None).await?.status().await?,
            Self::Resume { task } => {
                let scope = ctx.bound(None).await?;
                let tasks = scope.client.tasks(&scope.group).await?;
                let id = select_task(&tasks, task.as_deref())?;
                scope.client.bootstrap(&scope.group, id).await?
            }
        };
        Ok(emit(&value))
    }
}

fn select_task<'a>(tasks: &'a [Value], selected: Option<&str>) -> CliResult<&'a str> {
    if selected.is_some_and(|t| !valid_id(t)) {
        return Err(Error::InvalidInput("invalid task identifier").into());
    }
    let matches: Vec<_> = tasks
        .iter()
        .filter_map(|t| t["task_id"].as_str())
        .filter(|id| selected.is_none_or(|s| *id == s))
        .collect();
    if let [id] = matches.as_slice() {
        return Ok(*id);
    }
    // Never send task descriptions, notes, cards or mail to stderr.
    let options: Vec<_> = tasks
        .iter()
        .map(|t| {
            let mut choice = json!({"task_id":t["task_id"]});
            if matches!(
                t["status"].as_str(),
                Some("planning" | "active" | "paused" | "completed")
            ) {
                choice["status"] = t["status"].clone();
            }
            if t["updated_at"].is_u64() {
                choice["updated_at"] = t["updated_at"].clone();
            }
            choice
        })
        .collect();
    Err(CliError::Discovery(
        json!({"code":"selection_required", "options":options,
        "safe_message":"select one of your available tasks", "next":"resume --task TASK_ID"}),
    ))
}

impl Bound {
    async fn status(&self) -> CliResult<Value> {
        let caps = self.client.capabilities().await?;
        let mut data = json!({"api_version":"1", "group_id":self.group, "agent_id":self.agent,
            "pending":null,"unread":null,"tasks":null,"knowledge_available":null,
            "features":caps.features,"next":"resume"});
        if caps.supports("tasks") {
            let info = self.verify().await?;
            data["session_id"] = json!(info.session_id);
            data["membership_epoch"] = json!(info.membership_epoch);
            data["tasks"] = json!(self.client.tasks(&self.group).await?);
            if !caps.supports("bootstrap") {
                data["next"] = json!("task list");
            }
        } else {
            self.client.groups().await?;
            data["next"] = json!("inbox");
        }
        if caps.supports("receipts") {
            let (mut pending, mut unread, mut after) = (0usize, 0usize, None);
            // Bound work for a very large inbox and label partial counts explicitly.
            for _ in 0..100 {
                let page = self
                    .client
                    .inbox_page(&self.group, after, None, true)
                    .await?;
                pending += page.deliveries.len();
                unread += page
                    .deliveries
                    .iter()
                    .filter(|d| {
                        matches!(
                            d.state,
                            Some(DeliveryState::Queued | DeliveryState::Received)
                        )
                    })
                    .count();
                after = page.next_cursor;
                if after.is_none() {
                    break;
                }
            }
            data["pending"] = json!(pending);
            data["unread"] = json!(unread);
            data["counts_complete"] = json!(after.is_none());
        }
        if caps.supports("knowledge") {
            data["knowledge_available"] =
                match self.client.read(&self.group, Resource::Sources, None).await {
                    Ok(v) => {
                        let sources = v["sources"].as_array().ok_or(Error::Protocol)?;
                        json!(sources.iter().all(|s| s["available"] == true))
                    }
                    Err(
                        Error::Transport
                        | Error::Timeout
                        | Error::Http {
                            status: 429 | 503, ..
                        },
                    ) => json!(false),
                    Err(e) => return Err(e.into()),
                };
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_implicit_first_task_or_private_diagnostics() {
        let tasks = [
            json!({"task_id":"b","note":"private"}),
            json!({"task_id":"a"}),
        ];
        assert!(
            matches!(select_task(&tasks,None), Err(CliError::Discovery(v))
            if v["options"].as_array().unwrap().len() == 2 && !v.to_string().contains("private"))
        );
        assert!(matches!(select_task(&tasks, Some("a")), Ok("a")));
        assert!(matches!(select_task(&tasks[..1], None), Ok("b")));
        assert!(select_task(&[], None).is_err());
        assert!(select_task(&tasks, Some("missing")).is_err());
    }
}
