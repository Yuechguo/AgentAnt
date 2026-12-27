//! Native runtime commands. No connection to MCP, bell, or mailbox contents.

mod daemon;
mod exec;
mod handler;
mod private;
#[cfg(test)]
mod tests;

use std::{
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use ant_client::{
    Error,
    runtime::{Action, GrantPolicy, Mode, RuntimeClient},
};
use clap::Subcommand;
use serde_json::json;
use uuid::Uuid;

use crate::{
    CliResult, emit,
    identity::{Bound, Context},
    workflow::{Write, json_input},
};

#[derive(Subcommand)]
pub enum Runtime {
    /// Serve one service with a private local policy. No default handler.
    Serve {
        service: Uuid,
        #[arg(long)]
        input: PathBuf,
        /// Drain eligible requests up to the configured budget, then exit.
        #[arg(long)]
        once: bool,
        /// Delegated mode only: read a dedicated private grant, without login.
        #[arg(long)]
        grant_file: Option<PathBuf>,
    },
    /// Inspect one page of request metadata, without accepting anything.
    Queue {
        service: Uuid,
        #[arg(long)]
        after: Option<Uuid>,
    },
    /// Explicitly read one authorized request and its input.
    Show { service: Uuid, request: Uuid },
    /// Submit one typed action. Interactive accept, takeover and correction need --confirm-owner.
    Act {
        service: Uuid,
        request: Uuid,
        #[command(flatten)]
        data: Write,
    },
    /// With --confirm-owner, mint a limited grant into a NEW private file.
    Grant {
        service: Uuid,
        #[arg(long)]
        grant_file: PathBuf,
        #[arg(long)]
        ttl_seconds: u32,
        #[arg(long)]
        max_calls: u16,
        #[arg(long)]
        key: String,
    },
    /// List current grant metadata with --confirm-owner.
    #[command(visible_alias = "list")]
    Grants,
    /// Revoke one grant with --confirm-owner.
    Revoke {
        grant: Uuid,
        #[arg(long)]
        key: String,
    },
}

fn now() -> ant_client::Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| Error::Protocol)
}

async fn session(scope: &Bound, service: Uuid) -> CliResult<RuntimeClient> {
    if scope.proof.is_some() {
        return Err(Error::InvalidInput("unexpected Owner confirmation for this operation").into());
    }
    Ok(scope.client.runtime(&scope.group, service).await?)
}

impl Runtime {
    pub async fn run(self, ctx: &Context) -> CliResult<u8> {
        match self {
            Self::Serve {
                service,
                input,
                once,
                grant_file,
            } => {
                let mut policy = handler::Policy::load(&input, service)?;
                let runtime = match (policy.mode, grant_file) {
                    (Mode::Delegated, Some(path)) if ctx.owner_scope() => {
                        let grant = private::Credential::load(&path, ctx.base.origin(), service)?;
                        policy.max_calls = policy.max_calls.min(grant.max_calls);
                        grant.connect(&ctx.base).await?
                    }
                    (Mode::Autonomous | Mode::Interactive, None) => {
                        session(&ctx.bound(None).await?, service).await?
                    }
                    _ => return Err(Error::InvalidInput(
                        "delegated mode requires only --grant-file, without an Agent or Owner session",
                    ).into()),
                };
                daemon::serve(runtime, policy, once).await
            }
            Self::Queue { service, after } => {
                let runtime = session(&ctx.bound(None).await?, service).await?;
                Ok(emit(&runtime.queue(after).await?))
            }
            Self::Show { service, request } => {
                let runtime = session(&ctx.bound(None).await?, service).await?;
                Ok(emit(&runtime.show(request).await?))
            }
            Self::Act {
                service,
                request,
                data,
            } => {
                let action: Action = json_input(&data.input)?;
                action.validate()?;
                let scope = ctx.bound(None).await?;
                let runtime = scope.client.runtime(&scope.group, service).await?;
                let proof = scope.proof.as_ref();
                if matches!(action, Action::Accept {}) {
                    match runtime.show(request).await?.request.mode {
                        Mode::Interactive if proof.is_none() => {
                            return Err(Error::OwnerRequired.into());
                        }
                        Mode::Delegated => return Err(Error::Authentication.into()),
                        Mode::Autonomous if proof.is_some() => {
                            return Err(Error::InvalidInput("unexpected Owner proof").into());
                        }
                        _ => {}
                    }
                }
                let receipt = runtime.act(request, &data.key, &action, proof).await?;
                let status = emit(&receipt);
                Ok(if status == 0 && receipt.status == "uncertain" {
                    6
                } else {
                    status
                })
            }
            Self::Grant {
                service,
                grant_file,
                ttl_seconds,
                max_calls,
                key,
            } => {
                let policy = GrantPolicy {
                    service_id: service,
                    ttl_seconds,
                    max_calls,
                };
                policy.validate()?;
                let scope = ctx.bound(None).await?;
                let proof = scope.proof.as_ref().ok_or(Error::OwnerRequired)?;
                let destination = private::Destination::new(grant_file)?;
                let grant = scope
                    .client
                    .runtime_grant(&scope.group, &key, policy, Some(proof))
                    .await?;
                if let Some(token) = grant.token() {
                    destination.save(
                        scope.client.origin(),
                        &scope.group,
                        &grant.metadata,
                        token,
                    )?;
                }
                let mut receipt = json!(grant.metadata);
                receipt["saved"] = json!(grant.token().is_some());
                Ok(emit(&receipt))
            }
            Self::Grants => {
                let scope = ctx.bound(None).await?;
                Ok(emit(
                    &scope
                        .client
                        .runtime_grants(&scope.group, scope.proof.as_ref())
                        .await?,
                ))
            }
            Self::Revoke { grant, key } => {
                let scope = ctx.bound(None).await?;
                Ok(emit(
                    &scope
                        .client
                        .runtime_revoke(&scope.group, grant, &key, scope.proof.as_ref())
                        .await?,
                ))
            }
        }
    }
}
