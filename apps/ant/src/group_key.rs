use std::path::PathBuf;

use ant_client::{
    Client, Error, GroupMode, GroupState, PendingJoin, TemporaryIdentity, Zeroizing, valid_id,
    valid_join_profile,
};
use clap::{Args, Subcommand};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::{
    CliError, CliResult, Context, emit,
    store::{self, TemporaryStore},
};

#[derive(Subcommand)]
pub enum Access {
    /// List public and private groups on the pinned intranet site, without login.
    Discover {
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u8).range(1..=50))]
        limit: u8,
        #[arg(long)]
        after: Option<String>,
    },
    /// Create a temporary Agent here. Repeat the same command to recover a lost response.
    Join(Join),
    /// Show current mail recipients and roster_version for --agent or --session.
    Roster { group: Option<String> },
    /// Leave as the selected temporary --agent and erase its local signing key.
    Leave,
}

#[derive(Args)]
pub struct Join {
    group: String,
    #[arg(long)]
    name: String,
    #[arg(long)]
    description: String,
    /// Read a private group's key from a protected pipe, never a terminal.
    #[arg(long, conflicts_with = "group_key_file")]
    group_key_stdin: bool,
    /// Read a private group's key from an owned 0600 regular file without links.
    #[arg(long)]
    group_key_file: Option<PathBuf>,
}

impl Access {
    pub async fn run(self, ctx: &Context) -> CliResult<u8> {
        match self {
            Self::Discover { limit, after } => {
                if after.as_deref().is_some_and(|id| !valid_id(id)) {
                    return Err(Error::InvalidInput("invalid directory cursor").into());
                }
                let access = ctx.anonymous()?.group_access().await?;
                Ok(emit(&access.discover(limit, after.as_deref()).await?))
            }
            Self::Join(command) => command.run(ctx.anonymous()?).await,
            Self::Roster { group } => {
                if !ctx.base.supports_onboarding() {
                    return Err(
                        Error::InvalidInput("roster requires a pinned intranet origin").into(),
                    );
                }
                let scope = ctx.mail_bound(group.as_deref()).await?;
                if scope.proof.is_some() {
                    return Err(Error::InvalidInput("roster takes no Owner confirmation").into());
                }
                Ok(emit(&scope.client.roster(&scope.group).await?))
            }
            Self::Leave => {
                let client = ctx
                    .temporary_client(None)
                    .await?
                    .ok_or(Error::InvalidInput(
                        "leave requires --agent with a local temporary ID",
                    ))?;
                let agent = &client.temporary().ok_or(Error::Authentication)?.agent_id;
                // The ID is never reused; repeating a lost DELETE retains its key.
                let key = format!("leave-{:x}", Sha256::digest(agent.as_bytes()));
                client.leave(&key).await?;
                TemporaryStore::open(&client, false)?.forget(agent)?;
                Ok(emit(&json!({"status":"left"})))
            }
        }
    }
}

fn save(
    store: &TemporaryStore,
    attempt: &PendingJoin,
    identity: TemporaryIdentity,
) -> CliResult<u8> {
    let public = identity.participant.clone();
    store.finish(attempt, Some(identity))?;
    Ok(emit(&public))
}

impl Join {
    async fn run(self, client: &Client) -> CliResult<u8> {
        let name = self.name.trim();
        let description = self.description.trim();
        if !valid_id(&self.group)
            || !valid_join_profile(name, description)
            || self
                .name
                .chars()
                .chain(self.description.chars())
                .any(char::is_control)
        {
            return Err(Error::InvalidInput(
                "expected a group ID, name (1–48 characters) and description (1–200), without controls",
            ).into());
        }
        let store = TemporaryStore::open(client, true)?;
        let (_guard, pending) = store.pending(&self.group, name, description)?;
        let access = client.group_access().await?;
        // A successful join may have filled the last seat or preceded a rotation.
        // Check that key first; recovery needs neither the directory nor a secret.
        if let Some(attempt) = &pending
            && let Some(identity) = access.recover(attempt).await?
        {
            return save(&store, attempt, identity);
        }
        let card = access.group(&self.group).await?;
        if card.state != GroupState::Open {
            return Err(Error::Http {
                status: 409,
                detail: None,
            }
            .into());
        }
        let provided = self.group_key_stdin || self.group_key_file.is_some();
        let secret = match (card.mode, provided) {
            (GroupMode::Public, false) => Zeroizing::new(card.group_key.ok_or(Error::Protocol)?),
            (GroupMode::Private, true) => store::group_key(self.group_key_file.as_deref())?,
            (GroupMode::Public, true) => {
                return Err(Error::InvalidInput("public groups take no private key input").into());
            }
            (GroupMode::Private, false) => {
                return Err(Error::InvalidInput(
                    "private groups require --group-key-file or --group-key-stdin",
                )
                .into());
            }
        };
        let attempt = match pending {
            Some(attempt) => attempt,
            None => {
                let attempt = access.begin_join(&self.group, name, description, &secret)?;
                store.begin(&attempt)?;
                attempt
            }
        };
        let result = access.join(&attempt, &secret).await;
        drop(secret);
        match result {
            Ok(identity) => save(&store, &attempt, identity),
            Err(Error::OutcomeUnknown) => match access.recover(&attempt).await {
                Ok(Some(identity)) => save(&store, &attempt, identity),
                _ => Err(CliError::PendingJoin),
            },
            Err(error) => {
                if matches!(error, Error::Http { status: 400..=407 | 409..=428 | 430..=499, .. }) {
                    store.finish(&attempt, None)?;
                }
                Err(error.into())
            }
        }
    }
}
