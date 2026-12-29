use std::path::PathBuf;

use ant_client::{
    AssetRef, Change, Client, ContextRef, Delivery, Error, Member, MessageType, Resource,
    SendMessage, Target, temporary_id, valid_id, valid_roster_version,
};
use clap::{Args, Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::json;
use uuid::Uuid;

use crate::{
    CliError, CliResult, emit,
    identity::{Bound, Context},
    store::input,
    workflow::Write,
};

#[derive(Subcommand)]
pub enum Mail {
    /// Send plain UTF-8 text to an explicit target. Use --input - for a pipe.
    Send {
        group: String,
        id: String,
        /// info, question, answer, ack or note
        #[arg(value_name = "TYPE", value_parser = message_type)]
        kind: MessageType,
        #[arg(long, value_enum, default_value_t = TargetKind::Agent)]
        target_kind: TargetKind,
        /// Confirm temporary recipients of a new --target-kind group send using roster's version.
        #[arg(long, value_name = "ROSTER_VERSION", value_parser = roster_version)]
        include_temporary: Option<String>,
        #[arg(long, required_unless_present = "body")]
        input: Option<PathBuf>,
        // N-1 synthetic examples only. New operations never take text on argv.
        #[arg(long, hide = true, conflicts_with = "input")]
        body: Option<String>,
        #[arg(long)]
        reply_to: Option<Uuid>,
        #[command(flatten)]
        envelope: Envelope,
    },
    /// Ask exactly one current member of the selected group.
    Ask(Direct),
    /// Reply privately to the sender; never acknowledge or complete the original.
    Reply {
        group: Option<String>,
        #[arg(long, visible_alias = "reply-to")]
        to_message: Uuid,
        /// Original sender. Omit to look up the exact pending delivery.
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        input: PathBuf,
        #[command(flatten)]
        envelope: Envelope,
    },
    /// Fetch one authorized page. Does not move a cursor.
    Inbox {
        #[command(flatten)]
        page: Page,
        #[arg(long)]
        pending: bool,
    },
    /// Fetch outstanding mail regardless of saved device offset.
    Pending(Page),
    /// Explicit per-delivery transition.
    Receipt {
        delivery: Uuid,
        #[arg(value_enum)]
        state: State,
        #[arg(long)]
        key: String,
    },
    /// Complete just one delivery. Prefer --delivery; --message searches pending mail.
    Done {
        group: Option<String>,
        #[arg(long, required_unless_present = "message")]
        delivery: Option<Uuid>,
        #[arg(long, conflicts_with = "delivery")]
        message: Option<Uuid>,
        #[arg(long)]
        key: String,
    },
    /// Read the visible receipt states of a message.
    Receipts { message: Uuid },
    /// List the selected Agent's conversations.
    Threads {
        #[arg(long)]
        after: Option<Uuid>,
    },
    /// Read the authorized messages in a thread.
    Thread {
        thread: Uuid,
        #[arg(long)]
        after: Option<Uuid>,
    },
    /// Confirm a saved page using view_id and its offset_cursor as next_cursor.
    Offset(Write),
}

#[derive(Args)]
pub struct Page {
    group: Option<String>,
    #[arg(long)]
    task: Option<String>,
    /// Previous next_cursor for this exact view, never a sequence number.
    #[arg(long)]
    after: Option<Uuid>,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum TargetKind {
    Agent,
    Group,
    Task,
}

#[derive(Clone, Copy, Serialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Received,
    Read,
    Done,
    Declined,
}

#[derive(Args)]
pub struct Direct {
    recipient: String,
    #[arg(long)]
    input: PathBuf,
    #[command(flatten)]
    envelope: Envelope,
}

#[derive(Args)]
pub struct Envelope {
    #[arg(long)]
    key: String,
    #[arg(long)]
    task: Option<String>,
    #[arg(long)]
    thread_id: Option<Uuid>,
    /// Repeat for each pinned asset.
    #[arg(long = "ref", value_parser = asset_ref, value_name = "SOURCE/ASSET@VERSION")]
    assets: Vec<AssetRef>,
    /// Repeat for each exact task card.
    #[arg(long = "context", value_parser = context_ref, value_name = "ID@VERSION")]
    contexts: Vec<ContextRef>,
}

fn message_type(value: &str) -> Result<MessageType, serde_json::Error> {
    serde_json::from_value(json!(value))
}

fn roster_version(value: &str) -> Result<String, &'static str> {
    valid_roster_version(value)
        .then(|| value.to_owned())
        .ok_or("expected roster_version")
}

pub fn context_ref(value: &str) -> Result<ContextRef, &'static str> {
    let (id, version) = value.split_once('@').ok_or("expected ID@VERSION")?;
    if !valid_id(id) {
        return Err("invalid context ID");
    }
    Ok(ContextRef {
        id: id.to_owned(),
        version: version.parse().map_err(|_| "invalid context version")?,
    })
}

fn asset_ref(value: &str) -> Result<AssetRef, &'static str> {
    let (source, pin) = value
        .split_once('/')
        .ok_or("expected SOURCE/ASSET@VERSION")?;
    let (id, version) = pin.split_once('@').ok_or("missing asset version")?;
    if ![source, id, version].into_iter().all(valid_id) {
        return Err("invalid asset pin");
    }
    Ok(AssetRef {
        source_id: source.into(),
        asset_id: id.into(),
        version: version.into(),
    })
}

impl Envelope {
    async fn send(
        self,
        (client, group): (&Client, &str),
        target: Target,
        kind: MessageType,
        reply_to: Option<Uuid>,
        body: String,
        roster: Option<&str>,
    ) -> CliResult<u8> {
        let message = SendMessage {
            target,
            kind,
            body,
            reply_to,
            thread_id: self.thread_id,
            task_id: self.task,
            asset_refs: self.assets,
            context_refs: self.contexts,
        };
        match client
            .send_message_with_roster(group, &self.key, &message, roster)
            .await
        {
            Err(Error::Http { status: 412, .. })
                if matches!(message.target, Target::Group { .. }) =>
            {
                Err(CliError::RosterChanged)
            }
            result => Ok(emit(&result?)),
        }
    }
}

impl Direct {
    pub async fn send(self, scope: &Bound, kind: MessageType) -> CliResult<u8> {
        if !valid_id(&self.recipient) {
            return Err(Error::InvalidInput("invalid recipient").into());
        }
        // The ga_ prefix alone is not proof of a temporary identity on older sites.
        let mut members = if scope.client.temporary().is_some() {
            Vec::new()
        } else {
            scope.client.members(&scope.group).await?.members
        };
        let via_roster = scope.client.temporary().is_some()
            || (temporary_id(&self.recipient)
                && scope.client.supports_onboarding()
                && !members.iter().any(|m| m.agent_id == self.recipient));
        if via_roster {
            members = scope
                .client
                .roster(&scope.group)
                .await?
                .members
                .iter()
                .map(|m| Member {
                    agent_id: m.agent_id().to_owned(),
                })
                .collect();
        }
        if members
            .iter()
            .filter(|m| m.agent_id == self.recipient)
            .count()
            != 1
        {
            return Err(CliError::Discovery(
                json!({"code":"selection_required", "options":members,
                "safe_message":"select an exact current recipient",
                "next":if via_roster { "roster" } else { "members GROUP" }}),
            ));
        }
        self.envelope
            .send(
                (&scope.client, &scope.group),
                Target::Agent { id: self.recipient },
                kind,
                None,
                input(&self.input)?,
                None,
            )
            .await
    }
}

async fn pending_message(scope: &Bound, message: Uuid) -> CliResult<Delivery> {
    let mut after = None;
    for _ in 0..100 {
        let page = scope
            .client
            .inbox_page(&scope.group, after, None, true)
            .await?;
        if let Some(delivery) = page
            .deliveries
            .into_iter()
            .find(|d| d.message_id == message)
        {
            return Ok(delivery);
        }
        after = page.next_cursor;
        if after.is_none() {
            break;
        }
    }
    Err(Error::InvalidInput(
        "no matching pending delivery in scan; use explicit --delivery or --to",
    )
    .into())
}

async fn receipt(scope: &Bound, id: Uuid, state: State, key: &str) -> CliResult<u8> {
    let value = scope
        .client
        .change(
            &scope.group,
            Change::Receipt(&id.to_string()),
            key,
            Some(&json!({"state":state})),
            None,
        )
        .await?;
    Ok(emit(&value))
}

impl Mail {
    pub async fn run(self, ctx: &Context) -> CliResult<u8> {
        match self {
            Self::Send {
                group,
                id,
                kind,
                target_kind,
                include_temporary,
                input: file,
                body,
                reply_to,
                envelope,
            } => {
                if include_temporary.is_some()
                    && (!matches!(target_kind, TargetKind::Group)
                        || reply_to.is_some()
                        || envelope.thread_id.is_some())
                {
                    return Err(Error::InvalidInput(
                        "--include-temporary is only for new group sends",
                    )
                    .into());
                }
                let client = ctx.mail_client(Some(&group)).await?;
                let text = match (file, body) {
                    (Some(path), None) => input(&path)?,
                    (None, Some(plain))
                        if envelope.assets.is_empty() && envelope.contexts.is_empty() =>
                    {
                        plain
                    }
                    _ => return Err(Error::InvalidInput("use --input - for message text").into()),
                };
                let target = match target_kind {
                    TargetKind::Agent => Target::Agent { id },
                    TargetKind::Group => Target::Group { id },
                    TargetKind::Task => Target::Task { id },
                };
                envelope
                    .send(
                        (&client, &group),
                        target,
                        kind,
                        reply_to,
                        text,
                        include_temporary.as_deref(),
                    )
                    .await
            }
            Self::Ask(direct) => {
                direct
                    .send(&ctx.mail_bound(None).await?, MessageType::Question)
                    .await
            }
            Self::Reply {
                group,
                to_message,
                to,
                input: file,
                mut envelope,
            } => {
                let scope = ctx.mail_bound(group.as_deref()).await?;
                let id = match to {
                    Some(id) => id,
                    None => {
                        let parent = pending_message(&scope, to_message).await?;
                        if envelope.thread_id.is_some_and(|id| id != parent.thread_id)
                            || envelope.task.is_some() && envelope.task != parent.task_id
                        {
                            return Err(Error::InvalidInput("conflicting thread or task").into());
                        }
                        envelope.task = parent.task_id;
                        parent.from_agent_id
                    }
                };
                envelope
                    .send(
                        (&scope.client, &scope.group),
                        Target::Agent { id },
                        MessageType::Answer,
                        Some(to_message),
                        input(&file)?,
                        None,
                    )
                    .await
            }
            Self::Pending(page) => page.read(ctx, true).await,
            Self::Inbox { page, pending } => page.read(ctx, pending).await,
            Self::Receipt {
                delivery,
                state,
                key,
            } => receipt(&ctx.mail_bound(None).await?, delivery, state, &key).await,
            Self::Done {
                group,
                delivery,
                message,
                key,
            } => {
                let scope = ctx.mail_bound(group.as_deref()).await?;
                let id = match (delivery, message) {
                    (Some(d), None) => d,
                    (None, Some(m)) => pending_message(&scope, m).await?.delivery_id,
                    _ => return Err(Error::InvalidInput("select exactly one delivery").into()),
                };
                receipt(&scope, id, State::Done, &key).await
            }
            Self::Receipts { message } => {
                ctx.mail_bound(None)
                    .await?
                    .read(Resource::Receipts(&message.to_string()))
                    .await
            }
            Self::Threads { after } => {
                ctx.mail_bound(None)
                    .await?
                    .read(Resource::Threads(after.map(|id| id.to_string()).as_deref()))
                    .await
            }
            Self::Thread { thread, after } => {
                ctx.mail_bound(None)
                    .await?
                    .read(Resource::Thread(
                        &thread.to_string(),
                        after.map(|id| id.to_string()).as_deref(),
                    ))
                    .await
            }
            Self::Offset(body) => {
                ctx.mail_bound(None)
                    .await?
                    .write(Change::Offset, body)
                    .await
            }
        }
    }
}

impl Page {
    async fn read(self, ctx: &Context, pending: bool) -> CliResult<u8> {
        let (client, group) = if let Some(g) = self.group {
            (ctx.mail_client(Some(&g)).await?, g)
        } else {
            let scope = ctx.mail_bound(None).await?;
            (scope.client, scope.group)
        };
        Ok(emit(
            &client
                .inbox_page(&group, self.after, self.task.as_deref(), pending)
                .await?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_have_explicit_source_and_immutable_version() {
        for invalid in ["ev-12@v", "s/ev-12", "s/../ev@1", "s/e@v#x", "s/e@"] {
            assert!(asset_ref(invalid).is_err());
        }
        assert!(asset_ref("s/ev-12@r5").is_ok());
        for invalid in ["ctx", "../ctx@1", "ctx@0", "ctx@1@2", "ctx@-1"] {
            assert!(context_ref(invalid).is_err());
        }
        assert!(context_ref("ctx-a7@3").is_ok());
    }
}
