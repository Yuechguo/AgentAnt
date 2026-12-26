//! Commands map one-to-one to closed client routes. The only free-form inputs
//! are a request body on a private stream/file and a plain-text search term.

use std::{
    num::NonZeroU64,
    path::{Path, PathBuf},
};

use ant_client::{Change, ContextRef, Error, Resource, valid_id};
use clap::{Args, Subcommand};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{CliResult, emit, identity::Bound, mail::context_ref, store::input};

#[derive(Args)]
pub struct Write {
    /// A single JSON object, piped with "-" or read from a private file.
    #[arg(long)]
    pub input: PathBuf,
    /// Caller-chosen stable operation ID. Retain before starting the write.
    #[arg(long)]
    pub key: String,
}

#[derive(Args)]
pub struct TaskWrite {
    task: String,
    #[command(flatten)]
    data: Write,
}

#[derive(Args)]
pub struct ItemWrite {
    task: String,
    item: String,
    #[command(flatten)]
    data: Write,
}

#[derive(Args)]
pub struct Page {
    task: String,
    #[arg(long)]
    after: Option<String>,
}

#[derive(Subcommand)]
pub enum Workflow {
    /// Task directory, plan revisions, decisions and results.
    #[command(subcommand)]
    Task(Task),
    /// Hand back or reconcile a versioned assignment. These actions never claim work.
    #[command(subcommand)]
    Item(Item),
    /// Versioned snapshots, requests and grants.
    #[command(subcommand)]
    Context(Card),
    /// Control an approved source. Never upload content as an Agent.
    #[command(subcommand)]
    Source(Source),
    /// Search an authorized scope. --input is plain text, not JSON.
    Search {
        #[arg(long)]
        input: PathBuf,
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        source: Option<String>,
        #[arg(long)]
        limit: Option<u16>,
    },
    /// Read a pinned version. No external addresses or "latest" inference.
    Asset {
        source: String,
        asset: String,
        version: String,
        #[arg(long)]
        task: Option<String>,
    },
    /// Owner-authorized operational metadata only.
    Audit,
}

#[derive(Subcommand)]
pub enum Task {
    List,
    Get {
        task: String,
    },
    Create(Write),
    Handshake(TaskWrite),
    HandshakeAck(TaskWrite),
    Round(TaskWrite),
    Plan(TaskWrite),
    Diff {
        task: String,
        topic: String,
        from: String,
        to: String,
    },
    /// Requires the Owner's explicit decision, topic, plan revision and digest.
    Agree(TaskWrite),
    Item(TaskWrite),
    Result(TaskWrite),
    /// Independent result review with the current version and assignment epoch.
    Review {
        task: String,
        result: Uuid,
        #[command(flatten)]
        data: Write,
    },
}

#[derive(Subcommand)]
pub enum Item {
    Release(ItemWrite),
    Suspend(ItemWrite),
    #[command(visible_alias = "reassign")]
    Reassignment(ItemWrite),
    ForceRelease(ItemWrite),
}

#[derive(Subcommand)]
pub enum Card {
    List(Page),
    Get {
        #[arg(value_parser = context_ref, value_name = "ID@VERSION")]
        pin: ContextRef,
    },
    Changes {
        id: String,
        #[arg(long)]
        after: u64,
    },
    Publish {
        #[arg(long)]
        if_match: Option<NonZeroU64>,
        #[command(flatten)]
        data: Write,
    },
    Revoke {
        id: String,
        #[arg(long)]
        if_match: NonZeroU64,
        #[arg(long)]
        key: String,
    },
    Request(Write),
    Requests(Page),
    CancelRequest {
        id: Uuid,
        #[arg(long)]
        key: String,
    },
    Grant(Write),
    Grants(Page),
    RevokeGrant {
        id: Uuid,
        #[arg(long)]
        key: String,
    },
}

#[derive(Subcommand)]
pub enum Source {
    List,
    Register(Write),
    Preview {
        source: String,
        #[arg(long)]
        key: String,
    },
    Manifest {
        source: String,
        preview: Uuid,
    },
    Approve {
        source: String,
        #[command(flatten)]
        data: Write,
    },
    /// Start another preview. Approval of the new manifest is a separate action.
    Sync {
        source: String,
        #[arg(long)]
        key: String,
    },
    /// Read state and missing batches. Only "published" is live.
    Run {
        source: String,
        run: Uuid,
    },
    Cancel {
        source: String,
        run: Uuid,
        #[arg(long)]
        key: String,
    },
    Revoke {
        source: String,
        #[arg(long)]
        key: String,
    },
}

pub fn json_input<T: DeserializeOwned>(path: &Path) -> CliResult<T> {
    serde_json::from_str(&input(path)?)
        .map_err(|_| Error::InvalidInput("malformed or unsupported JSON body").into())
}

impl Bound {
    pub async fn read(&self, resource: Resource<'_>) -> CliResult<u8> {
        Ok(emit(
            &self
                .client
                .read(&self.group, resource, self.proof.as_ref())
                .await?,
        ))
    }

    pub async fn change(
        &self,
        action: Change<'_>,
        key: &str,
        body: Option<Value>,
    ) -> CliResult<u8> {
        let value = self
            .client
            .change(&self.group, action, key, body.as_ref(), self.proof.as_ref())
            .await?;
        let status = emit(&value);
        if value["status"] == "uncertain" && status == 0 {
            Ok(6)
        } else {
            Ok(status)
        }
    }

    pub async fn write(&self, action: Change<'_>, data: Write) -> CliResult<u8> {
        self.change(action, &data.key, Some(json_input(&data.input)?))
            .await
    }
}

impl Workflow {
    pub async fn run(self, scope: &Bound) -> CliResult<u8> {
        match self {
            Self::Task(command) => command.run(scope).await,
            Self::Item(command) => command.run(scope).await,
            Self::Context(command) => command.run(scope).await,
            Self::Source(command) => command.run(scope).await,
            Self::Search {
                input: file,
                task,
                source,
                limit,
            } => {
                let query = input(&file)?;
                let result = scope
                    .client
                    .search(
                        &scope.group,
                        query.trim(),
                        source.as_deref(),
                        task.as_deref(),
                        limit,
                    )
                    .await?;
                Ok(emit(&result))
            }
            Self::Asset {
                source,
                asset,
                version,
                task,
            } => {
                scope
                    .read(Resource::Asset(&source, &asset, &version, task.as_deref()))
                    .await
            }
            Self::Audit => scope.read(Resource::Audit).await,
        }
    }
}

impl Task {
    async fn run(self, s: &Bound) -> CliResult<u8> {
        match self {
            Self::List => Ok(emit(&json!({"tasks":s.client.tasks(&s.group).await?}))),
            Self::Get { task } => s.read(Resource::Task(&task)).await,
            Self::Create(data) => s.write(Change::CreateTask, data).await,
            Self::Handshake(w) => s.write(Change::Handshake(&w.task), w.data).await,
            Self::HandshakeAck(w) => s.write(Change::HandshakeAck(&w.task), w.data).await,
            Self::Round(w) => s.write(Change::Round(&w.task), w.data).await,
            Self::Plan(w) => s.write(Change::Plan(&w.task), w.data).await,
            Self::Agree(w) => s.write(Change::Agree(&w.task), w.data).await,
            Self::Item(w) => s.write(Change::CreateItem(&w.task), w.data).await,
            Self::Result(w) => s.write(Change::Result(&w.task), w.data).await,
            Self::Review { task, result, data } => {
                s.write(Change::Review(&task, &result.to_string()), data)
                    .await
            }
            Self::Diff {
                task,
                topic,
                from,
                to,
            } => {
                let task = s.client.read(&s.group, Resource::Task(&task), None).await?;
                Ok(emit(&diff(&task, &topic, &from, &to)?))
            }
        }
    }
}

fn diff(task: &Value, topic: &str, from: &str, to: &str) -> CliResult<Value> {
    let plan = |rev: &str| {
        task["plan_history"]
            .as_array()
            .and_then(|history| {
                history
                    .iter()
                    .find(|p| p["topic_id"] == topic && p["plan_rev"] == rev)
            })
            .ok_or(Error::Http {
                status: 404,
                detail: None,
            })
    };
    let (a, b) = (plan(from)?, plan(to)?);
    let mut changes = json!({});
    for field in [
        "body",
        "criteria",
        "responsible",
        "reviewers",
        "deputies",
        "digest",
        "legacy_md5",
    ] {
        if a[field] != b[field] {
            changes[field] = json!({"before":a[field],"after":b[field]});
        }
    }
    Ok(json!({"topic_id":topic,"from":from,"to":to,"changes":changes}))
}

impl Item {
    async fn run(self, s: &Bound) -> CliResult<u8> {
        match self {
            Self::Release(w) => s.write(Change::Release(&w.task, &w.item), w.data).await,
            Self::Suspend(w) => s.write(Change::Suspend(&w.task, &w.item), w.data).await,
            Self::Reassignment(w) => s.write(Change::Reassign(&w.task, &w.item), w.data).await,
            Self::ForceRelease(w) => {
                s.write(Change::ForceRelease(&w.task, &w.item), w.data)
                    .await
            }
        }
    }
}

impl Card {
    async fn run(self, s: &Bound) -> CliResult<u8> {
        match self {
            Self::List(p) => {
                s.read(Resource::Contexts(&p.task, p.after.as_deref()))
                    .await
            }
            Self::Get { pin } => s.read(Resource::Context(&pin.id, pin.version)).await,
            Self::Changes { id, after } => s.read(Resource::ContextChanges(&id, after)).await,
            Self::Publish { if_match, data } => s.write(Change::Publish(if_match), data).await,
            Self::Revoke { id, if_match, key } => {
                s.change(Change::RevokeContext(&id, if_match), &key, None)
                    .await
            }
            Self::Request(w) => s.write(Change::RequestContext, w).await,
            Self::Requests(p) => {
                s.read(Resource::Requests(&p.task, p.after.as_deref()))
                    .await
            }
            Self::CancelRequest { id, key } => {
                s.change(Change::CancelRequest(&id.to_string()), &key, None)
                    .await
            }
            Self::Grant(w) => s.write(Change::Grant, w).await,
            Self::Grants(p) => s.read(Resource::Grants(&p.task, p.after.as_deref())).await,
            Self::RevokeGrant { id, key } => {
                s.change(Change::RevokeGrant(&id.to_string()), &key, None)
                    .await
            }
        }
    }
}

impl Source {
    async fn run(self, s: &Bound) -> CliResult<u8> {
        match self {
            Self::List => s.read(Resource::Sources).await,
            Self::Register(data) => s.write(Change::RegisterSource, data).await,
            Self::Preview { source, key } => {
                if !valid_id(&source) {
                    return Err(Error::InvalidInput("invalid source").into());
                }
                s.change(Change::Preview, &key, Some(json!({"source_id":source})))
                    .await
            }
            Self::Manifest { source, preview } => {
                s.read(Resource::Manifest(&source, &preview.to_string()))
                    .await
            }
            Self::Approve { source, data } => s.write(Change::Approve(&source), data).await,
            Self::Sync { source, key } => {
                s.change(Change::Sync(&source), &key, Some(json!({}))).await
            }
            Self::Run { source, run } => s.read(Resource::Run(&source, &run.to_string())).await,
            Self::Cancel { source, run, key } => {
                s.change(
                    Change::Cancel(&source, &run.to_string()),
                    &key,
                    Some(json!({})),
                )
                .await
            }
            Self::Revoke { source, key } => {
                s.change(Change::RevokeSource(&source), &key, None).await
            }
        }
    }
}
