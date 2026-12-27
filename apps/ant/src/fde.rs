//! One business template on the native workflow API. Routing, deadlines,
//! corrections and publication belong to the service, not this process.

mod report;
#[cfg(test)]
mod tests;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

use ant_client::{AssetRef, Error, valid_id};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::time::{Instant, sleep};
use uuid::Uuid;

use crate::{
    CliResult, emit,
    identity::Bound,
    workflow::{Write, json_input},
};

const NAME: &str = "fde-weekly";
const VERSION: &str = "v1";
const REPORT_VERSION: &str = "fde-weekly/v1";
const READY: &str = "delivery_ready";
const RELEASE: &str = "target_release";
const BLOCKERS: &str = "open_blockers";

struct Field {
    id: &'static str,
    capability: &'static str,
    metric: &'static str,
}

const fn field(id: &'static str, capability: &'static str, metric: &'static str) -> Field {
    Field {
        id,
        capability,
        metric,
    }
}

const FIELDS: [Field; 15] = [
    field("W01", "fde.cpm", READY),
    field("W02", "fde.cpm", RELEASE),
    field("W03", "fde.cpm", BLOCKERS),
    field("W04", "fde.cpm", "customer_feedback"),
    field("W05", "fde.tpm", READY),
    field("W06", "fde.tpm", RELEASE),
    field("W07", "fde.tpm", BLOCKERS),
    field("W08", "fde.tpm", "validation_summary"),
    field("W09", "fde.lead", READY),
    field("W10", "fde.lead", RELEASE),
    field("W11", "fde.lead", BLOCKERS),
    field("W12", "fde.lead", "next_actions"),
    field("W13", "fde.triage", READY),
    field("W14", "fde.triage", RELEASE),
    field("W15", "fde.triage", BLOCKERS),
];

impl Field {
    fn input(&self, period: &str) -> Value {
        let role = self.capability.trim_start_matches("fde.");
        json!({"field":format!("{role}_{}", self.metric), "period":period})
    }
}

#[derive(Subcommand)]
pub enum Fde {
    /// Collect 15 weekly answers and stage a draft. Never approve or publish.
    Weekly {
        #[command(flatten)]
        data: Write,
        /// Return the start receipt immediately. Continue later with fde resume.
        #[arg(long)]
        start_only: bool,
    },
    /// Follow an existing weekly run and stage only if ready. Does not unpause it.
    Resume {
        run: Uuid,
        #[command(flatten)]
        data: Write,
    },
    /// Emit the native start spec for one period, without recipients or writes.
    Spec {
        /// The same JSON object as weekly, from a private file or piped stdin.
        #[arg(long)]
        input: PathBuf,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Weekly {
    period: String,
    recipients: Vec<String>,
    timeout_seconds: u64,
    #[serde(default)]
    providers: BTreeMap<String, String>,
}

impl Weekly {
    fn read(path: &Path, requester: &str) -> CliResult<Self> {
        Ok(json_input::<Self>(path)?.validated(requester)?)
    }

    fn validated(mut self, requester: &str) -> ant_client::Result<Self> {
        if !self.period.split_once("-W").is_some_and(|(year, week)| {
            year.len() == 4
                && year != "0000"
                && year.bytes().all(|b| b.is_ascii_digit())
                && week.len() == 2
                && week.bytes().all(|b| b.is_ascii_digit())
                && matches!(week.parse::<u8>(), Ok(1..=53))
        }) || !(5..=604_800).contains(&self.timeout_seconds)
        {
            return Err(Error::InvalidInput(
                "expected YYYY-Www and timeout_seconds 5..604800",
            ));
        }
        // The server freezes the audience in ID order. Canonicalize before
        // both submitting a draft and checking a recovered draft.
        self.recipients.sort_unstable();
        if !(1..=64).contains(&self.recipients.len())
            || self.recipients.windows(2).any(|ids| ids[0] == ids[1])
            || self
                .recipients
                .iter()
                .any(|id| !valid_id(id) || id == requester)
        {
            return Err(Error::InvalidInput(
                "expected 1..64 distinct recipient IDs excluding the author",
            ));
        }
        if self.providers.iter().any(|(cap, id)| {
            !FIELDS.iter().any(|f| f.capability == cap) || !valid_id(id) || id == requester
        }) {
            return Err(Error::InvalidInput("invalid weekly capability or provider"));
        }
        Ok(self)
    }

    fn spec(&self) -> Value {
        let steps = FIELDS
            .iter()
            .map(|f| {
                let mut step = json!({
                    "step_id":f.id, "capability":f.capability, "version":VERSION,
                    "input":f.input(&self.period)
                });
                if let Some(provider) = self.providers.get(f.capability) {
                    step["provider"] = json!(provider);
                }
                step
            })
            .collect::<Vec<_>>();
        json!({
            "name":NAME, "timeout_seconds":self.timeout_seconds, "required":FIELDS.len(),
            "allow_partial":true, "steps":steps
        })
    }
}

// Deserialize only the fields needed by this application. In particular, no
// reason, private runtime context, events, or usage is copied to a report.
#[derive(Deserialize)]
struct Run {
    run_id: Uuid,
    name: String,
    requester: String,
    status: State,
    revision: u64,
    deadline: u64,
    total: usize,
    completed: usize,
    required: usize,
    allow_partial: bool,
    steps: Vec<Step>,
    draft: Option<Draft>,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum State {
    Running,
    Paused,
    Ready,
    AwaitingApproval,
    Published,
    Cancelled,
    Failed,
}

#[derive(Deserialize)]
struct Step {
    run_id: Uuid,
    request_id: Uuid,
    step_id: String,
    agent_id: String,
    capability: String,
    version: String,
    input: Value,
    status: String,
    output: Option<Answer>,
    asset_refs: Vec<AssetRef>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    answer: String,
}

#[derive(Deserialize)]
struct Draft {
    digest: String,
    revision: u64,
    recipients: Vec<String>,
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl Run {
    // A run name alone is not authority to distribute an arbitrary workflow's output.
    fn checked(
        value: Value,
        id: Uuid,
        requester: &str,
        input: &Weekly,
    ) -> ant_client::Result<Self> {
        let mut run: Self = serde_json::from_value(value).map_err(|_| Error::Protocol)?;
        if run.run_id != id
            || run.requester != requester
            || run.revision == 0
            || run.completed > run.total
        {
            return Err(Error::Protocol);
        }
        run.steps.sort_unstable_by(|a, b| a.step_id.cmp(&b.step_id));
        if run.name != NAME
            || !run.allow_partial
            || run.total != FIELDS.len()
            || run.required != FIELDS.len()
            || run.steps.len() != FIELDS.len()
            || run.steps.iter().zip(&FIELDS).any(|(s, f)| {
                s.run_id != id
                    || s.step_id != f.id
                    || s.capability != f.capability
                    || s.version != VERSION
                    || s.input != f.input(&input.period)
                    || !valid_id(&s.agent_id)
                    || input
                        .providers
                        .get(f.capability)
                        .is_some_and(|id| id != &s.agent_id)
            })
        {
            return Err(Error::InvalidInput(
                "run does not match the weekly template, period or provider pins",
            ));
        }
        Ok(run)
    }

    fn summary(&self, input: &Weekly) -> ant_client::Result<Value> {
        let mut out = json!({
            "run_id":self.run_id, "status":self.status, "revision":self.revision,
            "period":input.period, "deadline":self.deadline, "total":self.total,
            "completed":self.completed
        });
        if self.status == State::Running {
            out["wait_expired"] = json!(true);
        }
        if matches!(self.status, State::AwaitingApproval | State::Published) {
            let draft = self.draft.as_ref().ok_or(Error::Protocol)?;
            if !valid_digest(&draft.digest)
                || draft.revision == 0
                || (self.status == State::AwaitingApproval && draft.revision != self.revision)
            {
                return Err(Error::Protocol);
            }
            if draft.recipients != input.recipients {
                return Err(Error::InvalidInput(
                    "an existing draft has different recipients",
                ));
            }
            out["digest"] = json!(draft.digest);
            out["draft_revision"] = json!(draft.revision);
            out["recipients"] = json!(draft.recipients);
        }
        Ok(out)
    }
}

#[derive(Deserialize, Serialize)]
struct Receipt {
    run_id: Uuid,
    status: State,
    revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    digest: Option<String>,
}

impl Receipt {
    fn checked(value: Value, draft_for: Option<(Uuid, u64)>) -> ant_client::Result<Self> {
        let receipt: Self = serde_json::from_value(value).map_err(|_| Error::OutcomeUnknown)?;
        let valid = match draft_for {
            None => {
                receipt.status == State::Running && receipt.revision > 0 && receipt.digest.is_none()
            }
            Some((id, source_revision)) => {
                receipt.run_id == id
                    && receipt.revision > source_revision
                    && receipt.status == State::AwaitingApproval
                    && receipt.digest.as_deref().is_some_and(valid_digest)
            }
        };
        if !valid {
            return Err(Error::OutcomeUnknown);
        }
        Ok(receipt)
    }
}

impl Fde {
    pub async fn run(self, scope: &Bound) -> CliResult<u8> {
        if scope.proof.is_some() {
            return Err(Error::InvalidInput("fde does not accept Owner confirmation").into());
        }
        scope.verify().await?;
        let (existing, data, start_only) = match self {
            Self::Spec { input } => return Ok(emit(&Weekly::read(&input, &scope.agent)?.spec())),
            Self::Weekly { data, start_only } => (None, data, start_only),
            Self::Resume { run, data } => (Some(run), data, false),
        };
        let input = Weekly::read(&data.input, &scope.agent)?;
        if !valid_id(&data.key) {
            return Err(Error::InvalidInput("invalid weekly operation key").into());
        }
        let id = match existing {
            Some(id) => id,
            None => {
                let raw = scope
                    .client
                    .start_workflow(&scope.group, &data.key, &input.spec())
                    .await?;
                let started = Receipt::checked(raw, None)?;
                if start_only {
                    return Ok(emit(&started));
                }
                started.run_id
            }
        };
        follow(scope, id, &input, &data.key).await
    }
}

async fn follow(scope: &Bound, id: Uuid, input: &Weekly, key: &str) -> CliResult<u8> {
    // A local wait budget (including a short grace period) is not a business
    // timeout. Only the server can transition to ready, even for partial runs.
    let until = Instant::now() + Duration::from_secs(input.timeout_seconds + 5);
    let mut delay = Duration::from_millis(250);
    loop {
        let raw = scope.client.workflow_run(&scope.group, id).await?;
        let run = Run::checked(raw, id, &scope.agent, input)?;
        let remaining = until.saturating_duration_since(Instant::now());
        match run.status {
            State::Running if !remaining.is_zero() => {
                sleep(delay.min(remaining)).await;
                delay = (delay * 2).min(Duration::from_secs(2));
            }
            State::Ready => {
                let report = report::render(&run, &input.period)?;
                let draft = json!({
                    "revision":run.revision, "body":report.body, "recipients":input.recipients
                });
                // Separate operation keys, including after a new source revision.
                let digest = Sha256::digest(format!("{id}:{}:{key}", run.revision));
                let draft_key = format!("fde-draft:{digest:x}");
                let staged = scope
                    .client
                    .draft_workflow(&scope.group, id, &draft_key, &draft)
                    .await?;
                let receipt = Receipt::checked(staged, Some((id, run.revision)))?;
                return Ok(emit(&json!({
                    "run_id":id, "status":receipt.status, "revision":receipt.revision,
                    "digest":receipt.digest, "recipients":input.recipients, "period":input.period,
                    "report_version":REPORT_VERSION, "source_revision":run.revision,
                    "body":report.body, "missing":report.missing, "conflicts":report.conflicts
                })));
            }
            _ => {
                let status = emit(&run.summary(input)?);
                return Ok(if run.status == State::Running {
                    5
                } else {
                    status
                });
            }
        }
    }
}
