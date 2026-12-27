//! Closed native transport commands. No free-form endpoints or actions.
use crate::{CliResult, identity::Bound, workflow::Write};
use ant_client::{Change, Resource};
use clap::{Args, Subcommand};
use uuid::Uuid;

#[derive(Subcommand)]
pub enum Native {
    /// Publish capabilities and discover authorized services in this group.
    #[command(subcommand)]
    Registry(Registry),
    /// Start, inspect, pause, draft and explicitly approve a workflow.
    #[command(subcommand)]
    Workflow(Workflow),
    /// Owner-approved finite timer and event templates.
    #[command(subcommand)]
    Trigger(Trigger),
}

#[derive(Args)]
pub struct Update {
    id: Uuid,
    #[command(flatten)]
    body: Write,
}

#[derive(Args)]
pub struct Remove {
    id: Uuid,
    #[arg(long)]
    key: String,
}

#[derive(Subcommand)]
pub enum Registry {
    List {
        #[arg(long)]
        capability: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        role: Option<String>,
        #[arg(long)]
        after: Option<String>,
    },
    Show {
        service: Uuid,
    },
    /// Confirm the service version, mode, schemas and ACLs as Owner.
    Publish(Write),
    Heartbeat(Update),
    Withdraw(Remove),
    /// Ask the provider for read or invoke rights.
    Request(Update),
    /// Provider view. Approved includes revocable, initially granted permissions.
    Access {
        #[arg(long, value_parser = ["pending", "approved"])]
        status: Option<String>,
        #[arg(long)]
        after: Option<Uuid>,
    },
    Decide(Update),
}

#[derive(Subcommand)]
pub enum Workflow {
    Start(Write),
    List {
        #[arg(long)]
        after: Option<String>,
    },
    Show {
        run: Uuid,
    },
    Events {
        run: Uuid,
        #[arg(long, default_value_t = 0)]
        after: u64,
    },
    /// Supply revision and action=pause, resume or cancel.
    Control(Update),
    /// Stage a report with explicit recipients. Does not send it.
    Draft(Update),
    /// Confirm the reviewed revision and digest as Owner; publishes by native mail.
    Approve(Update),
}

#[derive(Subcommand)]
pub enum Trigger {
    Create(Write),
    List,
    /// Supply the registered event and a stable event_id from the producer.
    Fire(Update),
    Stop(Remove),
}

impl Native {
    pub async fn run(self, s: &Bound) -> CliResult<u8> {
        match self {
            Self::Registry(command) => match command {
                Registry::List {
                    capability,
                    kind,
                    role,
                    after,
                } => {
                    s.read(Resource::Directory {
                        capability: capability.as_deref(),
                        kind: kind.as_deref(),
                        role: role.as_deref(),
                        after: after.as_deref(),
                    })
                    .await
                }
                Registry::Show { service } => s.read(Resource::Service(&service.to_string())).await,
                Registry::Publish(w) => s.write(Change::PublishService, w).await,
                Registry::Heartbeat(w) => {
                    s.write(Change::Heartbeat(&w.id.to_string()), w.body).await
                }
                Registry::Withdraw(r) => {
                    s.change(Change::WithdrawService(&r.id.to_string()), &r.key, None)
                        .await
                }
                Registry::Request(w) => {
                    s.write(Change::RequestServiceAccess(&w.id.to_string()), w.body)
                        .await
                }
                Registry::Access { status, after } => {
                    s.read(Resource::ServiceAccess(status.as_deref(), after))
                        .await
                }
                Registry::Decide(w) => {
                    s.write(Change::DecideServiceAccess(&w.id.to_string()), w.body)
                        .await
                }
            },
            Self::Workflow(command) => match command {
                Workflow::Start(w) => s.write(Change::StartWorkflow, w).await,
                Workflow::List { after } => s.read(Resource::Workflows(after.as_deref())).await,
                Workflow::Show { run } => s.read(Resource::Workflow(&run.to_string())).await,
                Workflow::Events { run, after } => {
                    s.read(Resource::WorkflowEvents(&run.to_string(), after))
                        .await
                }
                Workflow::Control(w) => {
                    s.write(Change::ControlWorkflow(&w.id.to_string()), w.body)
                        .await
                }
                Workflow::Draft(w) => {
                    s.write(Change::DraftWorkflow(&w.id.to_string()), w.body)
                        .await
                }
                Workflow::Approve(w) => {
                    s.write(Change::ApproveWorkflow(&w.id.to_string()), w.body)
                        .await
                }
            },
            Self::Trigger(command) => match command {
                Trigger::Create(w) => s.write(Change::CreateTrigger, w).await,
                Trigger::List => s.read(Resource::Triggers).await,
                Trigger::Fire(w) => {
                    s.write(Change::TriggerEvent(&w.id.to_string()), w.body)
                        .await
                }
                Trigger::Stop(r) => {
                    s.change(Change::StopTrigger(&r.id.to_string()), &r.key, None)
                        .await
                }
            },
        }
    }
}
