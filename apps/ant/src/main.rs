mod bell;
mod discovery;
mod extensions;
mod fde;
mod group_key;
mod identity;
mod install;
mod local_memory;
mod mail;
mod mcp;
mod native;
mod onboard;
mod online;
mod runtime;
mod store;
mod workflow;

use std::{
    io::{self, Write},
    num::NonZeroU64,
    process::ExitCode,
};

use ant_client::{Claim, Error, Operation, OwnerAction, Resolution};
use clap::{Args, Parser, Subcommand};
use identity::{Context, Identity, Selection};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

type CliResult<T> = Result<T, CliError>;

enum CliError {
    Client(Error),
    Selection(Vec<Value>),
    Discovery(Value),
    Install(&'static str, io::ErrorKind),
    PendingJoin,
    RosterChanged,
    Store,
}

impl From<Error> for CliError {
    fn from(error: Error) -> Self {
        Self::Client(error)
    }
}

#[derive(Parser)]
#[command(
    name = "agentant",
    version,
    about = "Non-interactive AgentAnt collaboration client",
    after_help = "Use discover --all for listed groups and how to join, join for temporary mail, onboard for browser approval, or login and init. Use status and resume for work. --input - reads piped stdin. Exit: 0 success, 2 input/selection, 3 login/approval, 4 conflict/resync, 5 unavailable, 6 verify original key."
)]
struct Cli {
    /// Emit JSON (always enabled).
    #[arg(long, global = true)]
    json: bool,
    /// Never prompt (always enabled).
    #[arg(long, global = true)]
    non_interactive: bool,
    #[command(flatten)]
    selection: Selection,
    #[command(subcommand)]
    command: Entry,
}

#[derive(Subcommand)]
enum Entry {
    /// Install this CLI and its AgentAnt skill for one runtime, offline and without sudo.
    Install(install::Install),
    /// Query an explicit private export offline; never connects to a server.
    #[command(subcommand)]
    LocalMemory(local_memory::Offline),
    #[command(flatten)]
    Service(Box<Command>),
}

#[derive(Subcommand)]
enum Command {
    /// Discover the public v1 protocol.
    Capabilities,
    #[command(flatten)]
    Identity(Identity),
    #[command(flatten)]
    GroupKey(group_key::Access),
    #[command(flatten)]
    Discovery(discovery::Discovery),
    #[command(flatten)]
    Mail(mail::Mail),
    #[command(flatten)]
    Workflow(workflow::Workflow),
    #[command(flatten)]
    Extensions(extensions::Extensions),
    #[command(flatten)]
    Native(native::Native),
    /// Run the explicitly selected Agent with a private online policy.
    Online(online::Online),
    /// Service-bound request handling, supervised execution and delegation.
    #[command(subcommand)]
    Runtime(runtime::Runtime),
    /// Field engineering weekly report workflow.
    #[command(subcommand)]
    Fde(fde::Fde),
    /// Read-only JSON-RPC tools over stdio, bound to exactly one Agent session.
    Mcp,
    /// Local antbell adapter. Notifications only; no auto-answer or task execution.
    #[command(subcommand, visible_alias = "antbell")]
    Bell(bell::Bell),
    /// List the Owner's memberships, or one Agent binding with --session.
    Groups,
    /// List visible agents in a group.
    Members { group: String },
    /// Claim a versioned work item.
    Claim {
        #[command(flatten)]
        target: Item,
        #[arg(long)]
        item_version: NonZeroU64,
        #[arg(long)]
        plan_rev: String,
        #[arg(long)]
        key: String,
    },
    /// Look up the original operation, target and key without replaying it.
    Resolve {
        #[command(subcommand)]
        original: Original,
    },
    /// Stream notification metadata as JSON lines until interrupted.
    Watch {
        #[arg(long)]
        last_event_id: Option<Uuid>,
        /// Stop after the first notification.
        #[arg(long)]
        once: bool,
    },
}

#[derive(Args)]
struct Item {
    group: String,
    task: String,
    item: String,
}

#[derive(Subcommand)]
#[command(rename_all = "snake_case")]
enum Original {
    /// Look up an Owner operation by action and the original key.
    Owner {
        /// register_agent, create_group, invite, join, issue_session, revoke_session, remove_member or disable_agent
        #[arg(value_parser = owner_action)]
        action: OwnerAction,
        #[arg(long)]
        key: String,
    },
    SendMessage {
        group: String,
        #[arg(long)]
        key: String,
    },
    ClaimItem {
        #[command(flatten)]
        target: Item,
        #[arg(long)]
        key: String,
    },
    /// Check for a committed extension action. The canonical target is data, not an HTTP route.
    Action {
        name: String,
        target: String,
        #[arg(long)]
        key: String,
    },
}

fn owner_action(value: &str) -> Result<OwnerAction, serde_json::Error> {
    serde_json::from_value(json!(value))
}

fn emit(value: &impl Serialize) -> u8 {
    let mut out = io::stdout().lock();
    if serde_json::to_writer(&mut out, value).is_err()
        || writeln!(out).is_err()
        || out.flush().is_err()
    {
        eprintln!(
            "{}",
            json!({"code":"output_failed","safe_message":"cannot write JSON to stdout"})
        );
        return 5;
    }
    0
}

fn resolution<T: Serialize>(result: Resolution<T>) -> u8 {
    let status = emit(&result);
    if status == 0 && matches!(result, Resolution::Unknown) {
        6
    } else {
        status
    }
}

async fn run(cli: Cli) -> CliResult<u8> {
    let command = match cli.command {
        Entry::Service(command) => *command,
        _ if cli.selection != Selection::default() => {
            return Err(Error::InvalidInput("offline commands take no session or server").into());
        }
        Entry::Install(command) => return command.run(),
        Entry::LocalMemory(command) => return command.run(),
    };
    let ctx = Context::new(cli.selection)?;
    Ok(match command {
        Command::Capabilities => emit(&ctx.base.capabilities().await?),
        Command::Identity(command) => return ctx.run(command).await,
        Command::GroupKey(command) => return command.run(&ctx).await,
        Command::Discovery(command) => return command.run(&ctx).await,
        Command::Mail(command) => return command.run(&ctx).await,
        Command::Workflow(command) => return command.run(&ctx.bound(None).await?).await,
        Command::Extensions(command) => return command.run(&ctx.bound(None).await?).await,
        Command::Native(command) => return command.run(&ctx.bound(None).await?).await,
        Command::Online(command) => return command.run(&ctx).await,
        Command::Runtime(command) => return command.run(&ctx).await,
        Command::Fde(command) => return command.run(&ctx.bound(None).await?).await,
        Command::Bell(command) => return command.run(&ctx).await,
        Command::Mcp => return mcp::serve(&ctx.bound(None).await?).await,
        Command::Groups if ctx.owner_scope() => emit(&ctx.owner_client()?.owner_groups().await?),
        Command::Groups => emit(&ctx.session(None)?.groups().await?),
        Command::Members { group } => emit(&ctx.session(Some(&group))?.members(&group).await?),
        Command::Claim {
            target,
            item_version,
            plan_rev,
            key,
        } => {
            let claim = Claim {
                item_version,
                plan_rev,
            };
            emit(
                &ctx.session(Some(&target.group))?
                    .claim_item(&target.group, &target.task, &target.item, &key, &claim)
                    .await?,
            )
        }
        Command::Resolve { original } => match original {
            Original::Owner { action, key } => {
                resolution(ctx.owner_client()?.resolve_owner(action, &key).await?)
            }
            Original::SendMessage { group, key } => {
                let op = Operation::SendMessage { group_id: &group };
                resolution(
                    ctx.mail_client(Some(&group))
                        .await?
                        .resolve(op, &key)
                        .await?,
                )
            }
            Original::ClaimItem { target, key } => {
                let op = Operation::ClaimItem {
                    group_id: &target.group,
                    task_id: &target.task,
                    item_id: &target.item,
                };
                resolution(ctx.session(Some(&target.group))?.resolve(op, &key).await?)
            }
            Original::Action { name, target, key } => {
                let scope = ctx.mail_bound(None).await?;
                let committed = scope
                    .client
                    .resolve_action(&scope.group, &name, &target, &key)
                    .await?;
                let status = emit(&json!({"status":if committed {"committed"} else {"unknown"}}));
                if status == 0 && !committed { 6 } else { status }
            }
        },
        Command::Watch {
            last_event_id,
            once,
        } => {
            let mut events = ctx.mail_client(None).await?.watch(last_event_id).await?;
            loop {
                let status = emit(&events.next_event().await?);
                if once || status != 0 {
                    break status;
                }
            }
        }
    })
}

fn report(error: CliError) -> u8 {
    let error = match error {
        CliError::Client(Error::Unsupported("group_key_join")) => {
            eprintln!(
                "{}",
                json!({"code":"unsupported_feature",
                "safe_message":"this site does not advertise group_key_join; use onboard or login and init"})
            );
            return 4;
        }
        CliError::PendingJoin => {
            eprintln!(
                "{}",
                json!({"code":"outcome_unknown",
                "safe_message":"rerun join with the same group, name and description to recover this attempt"})
            );
            return 6;
        }
        CliError::RosterChanged => {
            eprintln!(
                "{}",
                json!({"code":"precondition_failed",
                "safe_message":"run roster and review the audience; confirm a new group send with --include-temporary ROSTER_VERSION"})
            );
            return 4;
        }
        CliError::Client(e) => e,
        CliError::Discovery(diagnostic) => {
            eprintln!("{diagnostic}");
            return 2;
        }
        CliError::Selection(options) => {
            eprintln!(
                "{}",
                json!({
                    "code":"selection_required",
                    "safe_message":"select a single login or session",
                    "options":options
                })
            );
            return 2;
        }
        CliError::Install(target, kind) => {
            let (exit, code, message) = if kind == io::ErrorKind::AlreadyExists {
                (
                    4,
                    "install_conflict",
                    "unsafe path or different installation; nothing will be overwritten",
                )
            } else {
                (
                    5,
                    "install_failed",
                    "check ownership, permissions and free space, then rerun the verified installer",
                )
            };
            eprintln!(
                "{}",
                json!({"code":code,"target":target,"safe_message":message})
            );
            return exit;
        }
        CliError::Store => {
            eprintln!(
                "{}",
                json!({
                    "code":"credential_store_error",
                    "safe_message":"cannot read or save private credentials; verify any remote write before retrying"
                })
            );
            return 5;
        }
    };
    let (exit, code) = match &error {
        Error::InvalidInput(_)
        | Error::Http {
            status: 400 | 422, ..
        } => (2, "invalid_input"),
        Error::Authentication
        | Error::Http {
            status: 401 | 403, ..
        } => (3, "authorization_required"),
        Error::OwnerRequired => (3, "owner_confirmation_required"),
        Error::SkillLockRequired => (3, "skill_lock_required"),
        Error::Http {
            status: 404 | 409 | 410 | 412,
            ..
        } => (4, "conflict"),
        Error::ResyncRequired => (4, "resync_required"),
        Error::Unsupported(_) => (4, "unsupported_feature"),
        Error::Timeout => (5, "timeout"),
        Error::Transport | Error::Http { .. } => (5, "unavailable"),
        Error::Protocol => (5, "invalid_response"),
        Error::OutcomeUnknown => (6, "outcome_unknown"),
    };
    if let Error::Http {
        detail: Some(body), ..
    } = &error
        && Uuid::parse_str(&body.request_id).is_ok()
    {
        // Never copy arbitrary server prose onto stderr.
        let known = matches!(
            body.code.as_str(),
            "invalid_request"
                | "unauthenticated"
                | "not_found"
                | "forbidden"
                | "idempotency_conflict"
                | "identity_conflict"
                | "conflict"
                | "limited"
                | "claim_conflict"
                | "precondition_failed"
                | "resync_required"
                | "retry_window_expired"
                | "unavailable"
        );
        eprintln!(
            "{}",
            json!({"code":if known { body.code.as_str() } else { code },
            "request_id":body.request_id, "retryable":body.retryable, "safe_message":error.to_string()})
        );
    } else {
        eprintln!("{}", json!({"code":code,"safe_message":error.to_string()}));
    }
    exit
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(help) if !help.use_stderr() => help.exit(),
        // Do not echo potentially private argument values in parser diagnostics.
        Err(_) => {
            return report(Error::InvalidInput("invalid or missing arguments; see --help").into())
                .into();
        }
    };
    run(cli).await.unwrap_or_else(report).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn command_tree_has_no_selector_conflicts_or_generic_escape_hatch() {
        Cli::command().debug_assert();
        for command in [
            "ant discover --limit 50 --after a",
            "ant discover --all",
            "ant discover --all --limit 1",
            "ant join g --name helper --description triage",
            "ant join g --name helper --description triage --group-key-stdin",
            "ant join g --name helper --description triage --group-key-file ./secret",
            "ant --agent ga_1234567890abcdef1234567890abcdef roster",
            "ant --agent ga_1234567890abcdef1234567890abcdef leave",
            "ant --session 3364244f-89a7-40ee-a5ed-56d52d9f77b3 roster g",
            "ant send g g info --target-kind group --include-temporary 1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef --key k --input -",
            "ant group join g --agent helper --key k",
            "ant threads --after 3364244f-89a7-40ee-a5ed-56d52d9f77b3",
            "ant --group g --agent a init",
            "ant --json --non-interactive ask b --task t --key x --input - --context c@1",
            "ant send g b info --input - --key x --ref git-methods/a@r1",
            "ant bell wait --once --poll",
            "ant antbell who",
            "ant registry list --kind expertise --capability fde.cpm",
            "ant workflow start --key batch --input -",
            "ant trigger list",
            "ant install --runtime cursor",
            "ant local-memory find --export notes --input -",
            "ant mcp",
        ] {
            assert!(Cli::try_parse_from(command.split_whitespace()).is_ok());
        }
        for command in [
            "ant discover --limit 51",
            "ant discover --all --after a",
            "ant join g --name helper",
            "ant join g --description triage",
            "ant join g --name helper --description triage --group-key literal",
            "ant join g --name helper --description triage --group-key-file path --group-key-stdin",
            "ant join g --name helper --description triage --key old",
            "ant send g g info --target-kind group --include-temporary bad --key k --input -",
            "ant send g g info --target-kind group --include-temporary ABCDEF1234567890abcdef1234567890abcdef1234567890abcdef1234567890 --key k --input -",
            "ant ask b --body text --key x",
            "ant search --query text",
            "ant task agree t --key x",
            "ant request GET /me",
            "ant mcp --path /tmp",
            "ant install",
            "ant install --runtime ../outside",
            "ant install --runtime cursor --force",
            "ant local-memory import --export notes --input -",
            "ant memory import --export notes --input -",
            "ant skill install --input - --key x --directory /tmp",
            "ant bell wait --exec anything",
        ] {
            assert!(Cli::try_parse_from(command.split_whitespace()).is_err());
        }
    }
}
