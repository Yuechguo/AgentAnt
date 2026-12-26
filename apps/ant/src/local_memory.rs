//! Local-only projection of an explicitly selected synthetic export. Nothing
//! here discovers files, runs tools, follows links or reads an IDE's state.

use std::{collections::HashSet, num::NonZeroU64, path::PathBuf};

use ant_client::{Change, Error, Resource, valid_id};
use clap::{Args, Subcommand};
use serde::{Deserialize, Serialize, de::IgnoredAny};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::{CliResult, emit, identity::Bound, workflow::json_input};

const INVALID: Error = Error::InvalidInput("invalid or ambiguous personal export or selection");

#[derive(Args)]
pub struct Inputs {
    /// One private, explicitly prepared JSON export. Never a directory.
    #[arg(long)]
    export: PathBuf,
    /// Private JSON selector, or - for piped stdin.
    #[arg(long)]
    input: PathBuf,
}

#[derive(Subcommand)]
pub enum Offline {
    /// List a project's summaries, optionally filtered by time and literal query.
    Find(Inputs),
    /// Project one exact revision for a named private destination. Does not upload.
    Preview(Inputs),
}

#[derive(Args)]
pub struct Import {
    #[command(flatten)]
    inputs: Inputs,
    /// Digest of the exact local preview reviewed by this Owner.
    #[arg(long)]
    digest: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Export {
    format: u8,
    source: String,
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    project: String,
    id: String,
    revision: String,
    at: NonZeroU64,
    parts: Vec<Part>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Part {
    Summary(String),
    Private(IgnoredAny),
    Tool(IgnoredAny),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    project: String,
    since: Option<u64>,
    until: Option<u64>,
    query: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    source: String,
    project: String,
    id: String,
    revision: String,
    workspace_id: String,
    owner_id: String,
    group_id: String,
    agent_id: String,
    membership_epoch: NonZeroU64,
}

#[derive(Serialize)]
struct Preview {
    pin: Pin,
    at: NonZeroU64,
    omitted: usize,
    body: String,
    key: String,
}

fn digest(value: &impl Serialize) -> CliResult<String> {
    let bytes = serde_json::to_vec(value).map_err(|_| INVALID)?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

// Reject the entire fragment rather than keeping text around a possible
// credential. This is a lab guard, not a substitute for human review.
fn allowed(summary: &str) -> bool {
    let lower = summary.to_ascii_lowercase();
    !summary.trim().is_empty()
        && !summary.chars().any(char::is_control)
        && ![
            "@",
            "://",
            "bearer",
            "authorization",
            "token=",
            "secret",
            "password",
            "api-key",
            "api_key",
            "private key",
            "sk-",
        ]
        .iter()
        .any(|s| lower.contains(s))
        && !summary.split_ascii_whitespace().any(|word| {
            word.len() >= 32
                && word
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        })
}

impl Entry {
    fn summaries(&self) -> impl Iterator<Item = &str> {
        self.parts.iter().filter_map(|p| match p {
            Part::Summary(s) if allowed(s) => Some(s.as_str()),
            _ => None,
        })
    }
}

impl Inputs {
    fn load(&self) -> CliResult<Export> {
        if self.export.as_os_str() == "-" {
            return Err(INVALID.into());
        }
        let file: Export = json_input(&self.export)?;
        let mut seen = HashSet::new();
        if file.format != 1
            || !valid_id(&file.source)
            || file.entries.len() > 512
            || file.entries.iter().any(|e| {
                !valid_id(&e.project)
                    || !valid_id(&e.id)
                    || !valid_id(&e.revision)
                    || !(1..=128).contains(&e.parts.len())
                    || !seen.insert((&e.project, &e.id, &e.revision))
            })
        {
            return Err(INVALID.into());
        }
        Ok(file)
    }

    fn find(&self) -> CliResult<u8> {
        let filter: Filter = json_input(&self.input)?;
        let since = filter.since.unwrap_or(0);
        if !valid_id(&filter.project)
            || filter.until.is_some_and(|end| end <= since)
            || filter
                .query
                .as_ref()
                .is_some_and(|q| q.trim().is_empty() || q.len() > 256)
        {
            return Err(INVALID.into());
        }
        let file = self.load()?;
        let mut hits = Vec::new();
        for e in &file.entries {
            if e.project != filter.project
                || e.at.get() < since
                || filter.until.is_some_and(|end| e.at.get() >= end)
            {
                continue;
            }
            let query = filter.query.as_deref().unwrap_or_default();
            if let Some(text) = e.summaries().find(|s| s.contains(query)) {
                let mut hit = json!({"id":e.id,"revision":e.revision,"at":e.at});
                if !query.is_empty() {
                    hit["excerpt"] = json!(text.chars().take(160).collect::<String>());
                }
                hits.push(hit);
            }
        }
        Ok(emit(
            &json!({"source":file.source,"project":filter.project,"hits":hits}),
        ))
    }

    fn preview(&self) -> CliResult<Preview> {
        let pin: Pin = json_input(&self.input)?;
        let file = self.load()?;
        if pin.source != file.source
            || [
                &pin.workspace_id,
                &pin.group_id,
                &pin.agent_id,
                &pin.owner_id,
            ]
            .iter()
            .any(|s| !valid_id(s))
        {
            return Err(INVALID.into());
        }
        let entry = file
            .entries
            .iter()
            .find(|e| e.project == pin.project && e.id == pin.id && e.revision == pin.revision)
            .ok_or(INVALID)?;
        let parts: Vec<_> = entry.summaries().collect();
        let body = parts.join("\n");
        if body.is_empty() || body.len() > 32768 {
            return Err(INVALID.into());
        }
        // Stable across devices; the server scopes this key to the binding.
        let revision = digest(&(&pin.source, &pin.project, &pin.id, &pin.revision))?;
        Ok(Preview {
            pin,
            at: entry.at,
            omitted: entry.parts.len() - parts.len(),
            body,
            key: format!("local-{revision}"),
        })
    }
}

impl Offline {
    pub fn run(self) -> CliResult<u8> {
        match self {
            Self::Find(inputs) => inputs.find(),
            Self::Preview(inputs) => {
                let preview = inputs.preview()?;
                Ok(emit(&json!({"digest":digest(&preview)?,"preview":preview})))
            }
        }
    }
}

impl Import {
    pub async fn save(self, s: &Bound) -> CliResult<u8> {
        let proof = s.proof.as_ref().ok_or(Error::OwnerRequired)?;
        let preview = self.inputs.preview()?;
        if digest(&preview)? != self.digest {
            return Err(Error::InvalidInput("preview changed; review it again").into());
        }
        let session = s.verify().await?;
        let pin = preview.pin;
        if pin.workspace_id != session.workspace_id
            || pin.owner_id != session.owner_id
            || pin.group_id != session.group_id
            || pin.agent_id != session.agent_id
            || pin.membership_epoch != session.membership_epoch
        {
            return Err(Error::Authentication.into());
        }
        let data = json!({"body":preview.body,"scope":"private"});
        let receipt = s
            .client
            .change(
                &s.group,
                Change::SaveMemory,
                &preview.key,
                Some(&data),
                Some(proof),
            )
            .await?;
        let id = receipt["id"].as_str().ok_or(Error::OutcomeUnknown)?;
        let verified = s
            .client
            .read(&s.group, Resource::Memory(id), Some(proof))
            .await
            .is_ok_and(|v| {
                v["version"] == 1 && v["scope"] == "private" && v["body"] == preview.body
            });
        let code = emit(&json!({"id":id,"committed":true,"verified":verified,"key":preview.key}));
        // An edited or forgotten record must never be recreated on a replay.
        Ok(if code == 0 && !verified { 6 } else { code })
    }
}
