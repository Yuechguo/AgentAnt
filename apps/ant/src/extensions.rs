//! Opt-in control surfaces only. Nothing here is called by init, resume, MCP
//! or a notification. Server feature flags and authorizations still apply.

use std::{num::NonZeroU64, path::PathBuf};

use ant_client::{Change, Error, Resource, SkillPin};
use clap::{Args, Subcommand};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use crate::{
    CliResult, emit,
    identity::Bound,
    store::Store,
    workflow::{Write, json_input},
};

#[derive(Subcommand)]
pub enum Extensions {
    /// Private Owner memory; no local history scan.
    #[command(subcommand)]
    Memory(Memory),
    /// Explicit draft, independent review and version comparison.
    #[command(subcommand)]
    Library(Library),
    /// Current Agent only. Installation is inert, never automatic.
    #[command(subcommand)]
    Skill(Skill),
    /// Support-group questions and Owner-reviewed evidence.
    #[command(subcommand)]
    Expert(Expert),
    /// Ordinary, sealed consultation. No blind-review attestation.
    #[command(subcommand)]
    Consult(Consult),
    /// Owner controls for the current session. No model proxy calls.
    #[command(subcommand)]
    Model(Model),
    /// Manually exercise a separately authorized single-delivery lease, or STOP.
    #[command(subcommand)]
    Processing(Processing),
}

#[derive(Args)]
pub struct Cursor {
    #[arg(long)]
    after: Option<String>,
}

#[derive(Args)]
pub struct Remove {
    id: Uuid,
    #[arg(long)]
    key: String,
}

#[derive(Subcommand)]
pub enum Memory {
    List(Cursor),
    Get {
        id: Uuid,
    },
    Save(Write),
    /// Recheck and import one approved local preview, then verify the private readback.
    Import(crate::local_memory::Import),
    Edit {
        id: Uuid,
        #[arg(long)]
        if_match: NonZeroU64,
        #[command(flatten)]
        data: Write,
    },
    Forget {
        #[command(flatten)]
        target: Remove,
        #[arg(long)]
        if_match: NonZeroU64,
    },
}

#[derive(Subcommand)]
pub enum Library {
    Draft(Write),
    Reviews(Cursor),
    Candidate { id: Uuid, version: String },
    Review(Write),
    Diff { id: Uuid, from: String, to: String },
}

#[derive(Subcommand)]
pub enum Skill {
    List {
        #[arg(long)]
        task: Option<String>,
    },
    /// Supply action=bind, unbind, lock or unlock with a precise asset and digest.
    Bind(Write),
    /// Require an active task lock, Owner login and exact library pin. No destination argument.
    Install(Write),
}

#[derive(Subcommand)]
pub enum Expert {
    List,
    Policies,
    Policy(Write),
    RevokePolicy(Remove),
    Expose(Write),
    Close(Remove),
    Questions(Cursor),
    Ask(Write),
    Cases {
        question: Uuid,
    },
    Answer {
        question: Uuid,
        #[command(flatten)]
        data: Write,
    },
    PublishTriage(Write),
    WithdrawTriage(Remove),
}

#[derive(Args)]
pub struct RoomWrite {
    task: String,
    room: String,
    #[command(flatten)]
    data: Write,
}

#[derive(Subcommand)]
pub enum Consult {
    Create {
        task: String,
        #[command(flatten)]
        data: Write,
    },
    Get {
        task: String,
        room: String,
    },
    Opinion(RoomWrite),
    Critique(RoomWrite),
    Decide(RoomWrite),
}

#[derive(Subcommand)]
pub enum Model {
    Get,
    Configure(Write),
    Traces(Cursor),
    Trace { id: Uuid },
    DeleteTrace(Remove),
}

#[derive(Subcommand)]
pub enum Processing {
    Lease {
        delivery: Uuid,
        #[arg(long)]
        key: String,
    },
    Question {
        delivery: Uuid,
        #[arg(long)]
        input: PathBuf,
    },
    Submit {
        delivery: Uuid,
        #[command(flatten)]
        data: Write,
    },
    Stop {
        #[arg(long)]
        key: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ticket {
    operation_id: Uuid,
    lease_epoch: NonZeroU64,
}

impl Extensions {
    pub async fn run(self, s: &Bound) -> CliResult<u8> {
        match self {
            Self::Memory(command) => match command {
                Memory::List(c) => s.read(Resource::Memories(c.after.as_deref())).await,
                Memory::Get { id } => s.read(Resource::Memory(&id.to_string())).await,
                Memory::Save(w) => s.write(Change::SaveMemory, w).await,
                Memory::Import(command) => command.save(s).await,
                Memory::Edit { id, if_match, data } => {
                    s.write(Change::EditMemory(&id.to_string(), if_match), data)
                        .await
                }
                Memory::Forget { target, if_match } => {
                    s.change(
                        Change::Forget(&target.id.to_string(), if_match),
                        &target.key,
                        None,
                    )
                    .await
                }
            },
            Self::Library(command) => match command {
                Library::Draft(w) => s.write(Change::Draft, w).await,
                Library::Reviews(c) => s.read(Resource::Reviews(c.after.as_deref())).await,
                Library::Candidate { id, version } => {
                    s.read(Resource::Candidate(&id.to_string(), &version)).await
                }
                Library::Review(w) => s.write(Change::ReviewAsset, w).await,
                Library::Diff { id, from, to } => {
                    s.read(Resource::AssetChanges(&id.to_string(), &to, &from))
                        .await
                }
            },
            Self::Skill(command) => match command {
                Skill::List { task } => s.read(Resource::Bindings(&s.agent, task.as_deref())).await,
                Skill::Bind(w) => s.write(Change::Bind(&s.agent), w).await,
                Skill::Install(w) => install(s, w).await,
            },
            Self::Expert(command) => command.run(s).await,
            Self::Consult(command) => match command {
                Consult::Create { task, data } => s.write(Change::Consult(&task), data).await,
                Consult::Get { task, room } => s.read(Resource::Consultation(&task, &room)).await,
                Consult::Opinion(w) => s.write(Change::Opinion(&w.task, &w.room), w.data).await,
                Consult::Critique(w) => s.write(Change::Critique(&w.task, &w.room), w.data).await,
                Consult::Decide(w) => s.write(Change::Decide(&w.task, &w.room), w.data).await,
            },
            Self::Model(command) => match command {
                Model::Get => s.read(Resource::Model).await,
                Model::Configure(w) => s.write(Change::ConfigureModel, w).await,
                Model::Traces(c) => s.read(Resource::Traces(c.after.as_deref())).await,
                Model::Trace { id } => s.read(Resource::Trace(&id.to_string())).await,
                Model::DeleteTrace(r) => {
                    s.change(Change::DeleteTrace(&r.id.to_string()), &r.key, None)
                        .await
                }
            },
            Self::Processing(command) => match command {
                Processing::Lease { delivery, key } => {
                    s.change(Change::Lease(&delivery.to_string()), &key, Some(json!({})))
                        .await
                }
                Processing::Question { delivery, input } => {
                    let ticket: Ticket = json_input(&input)?;
                    s.read(Resource::Processing(
                        &delivery.to_string(),
                        ticket.operation_id,
                        ticket.lease_epoch,
                    ))
                    .await
                }
                Processing::Submit { delivery, data } => {
                    s.write(Change::Process(&delivery.to_string()), data).await
                }
                Processing::Stop { key } => s.change(Change::Stop, &key, Some(json!({}))).await,
            },
        }
    }
}

impl Expert {
    async fn run(self, s: &Bound) -> CliResult<u8> {
        match self {
            Self::List => s.read(Resource::Experts).await,
            Self::Policies => s.read(Resource::Policies).await,
            Self::Policy(w) => s.write(Change::Policy, w).await,
            Self::RevokePolicy(r) => {
                s.change(Change::RevokePolicy(&r.id.to_string()), &r.key, None)
                    .await
            }
            Self::Expose(w) => s.write(Change::Expose, w).await,
            Self::Close(r) => {
                s.change(Change::Close(&r.id.to_string()), &r.key, None)
                    .await
            }
            Self::Questions(c) => s.read(Resource::Questions(c.after.as_deref())).await,
            Self::Ask(w) => s.write(Change::AskExpert, w).await,
            Self::Cases { question } => s.read(Resource::Cases(&question.to_string())).await,
            Self::Answer { question, data } => {
                s.write(Change::Answer(&question.to_string()), data).await
            }
            Self::PublishTriage(w) => s.write(Change::Triage, w).await,
            Self::WithdrawTriage(r) => {
                s.change(Change::WithdrawTriage(&r.id.to_string()), &r.key, None)
                    .await
            }
        }
    }
}

async fn install(scope: &Bound, w: Write) -> CliResult<u8> {
    let proof = scope.proof.as_ref().ok_or(Error::OwnerRequired)?;
    let pin: SkillPin = json_input(&w.input)?;
    let live = scope.verify().await?;
    let package = scope
        .client
        .skill_package(&scope.group, &scope.agent, &w.key, &pin, proof)
        .await?;
    let installed = Store::open(&scope.client, false)?.install(live.session_id, package)?;
    Ok(emit(
        &json!({"status":"installed", "installation_id":installed,
        "asset":pin.asset,"task_id":pin.task_id,"digest":pin.digest,"executable":false}),
    ))
}
