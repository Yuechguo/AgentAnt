//! Closed local policy. The only dispatch key supplied by a request is an
//! exact step ID; no request can supply a program, arguments, or policy.

use std::{
    collections::{HashMap, HashSet},
    fmt,
    num::NonZeroU64,
    path::{Path, PathBuf},
};

use ant_client::{
    AssetRef, Error,
    runtime::{Action, Details, Mode, RuntimeClient, Usage},
    valid_id,
};
use serde::{Deserialize, Deserializer, de};
use serde_json::{Map, Value};
use tokio::time::Instant;
use uuid::Uuid;

use super::exec::Executable;
use crate::{CliResult, workflow::json_input};

const INVALID: Error = Error::InvalidInput(
    "expected a matching service policy, 1..1000 calls, concurrency 1..8 and an explicit approved handler",
);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    service_id: Option<Uuid>,
    mode: Mode,
    max_calls: Option<u16>,
    concurrency: Option<u8>,
    handler: Option<HandlerSpec>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum HandlerSpec {
    Answers {
        #[serde(deserialize_with = "unique_answers")]
        answers: HashMap<String, Answer>,
    },
    Exec {
        executable: PathBuf,
        sha256: String,
        steps: Vec<String>,
        timeout_ms: u64,
    },
}

// The same small reply grammar is used for a synthetic answer and stdout.
// A handler cannot choose the destination, epoch, or an Owner-only action.
#[derive(Clone, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Answer {
    Output {
        output: Map<String, Value>,
        #[serde(default)]
        asset_refs: Vec<AssetRef>,
        usage: Option<Usage>,
    },
    Decline {
        decline: String,
    },
}

impl Answer {
    fn into_action(self, lease_epoch: NonZeroU64) -> Action {
        match self {
            Self::Output {
                output,
                asset_refs,
                usage,
            } => Action::Result {
                lease_epoch,
                output,
                asset_refs,
                usage,
            },
            Self::Decline { decline } => Action::Decline {
                lease_epoch,
                reason: decline,
            },
        }
    }
}

fn unique_answers<'de, D: Deserializer<'de>>(de: D) -> Result<HashMap<String, Answer>, D::Error> {
    struct Answers;
    impl<'de> de::Visitor<'de> for Answers {
        type Value = HashMap<String, Answer>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("unique approved step IDs")
        }

        fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut answers = HashMap::new();
            while let Some((step, answer)) = map.next_entry::<String, Answer>()? {
                if !valid_id(&step) || answers.insert(step, answer).is_some() {
                    return Err(de::Error::custom("invalid or duplicate step"));
                }
            }
            Ok(answers)
        }
    }
    de.deserialize_map(Answers)
}

enum Handler {
    Notify,
    Answers(HashMap<String, Answer>),
    Exec(HashSet<String>, Executable),
}

pub(super) struct Policy {
    pub mode: Mode,
    pub max_calls: u16,
    pub concurrency: u8,
    handler: Handler,
}

impl Policy {
    pub fn load(path: &Path, service: Uuid) -> CliResult<Self> {
        let spec: Config = json_input(path)?;
        Self::prepare(spec, service, path != Path::new("-"))
    }

    fn prepare(spec: Config, service: Uuid, from_file: bool) -> CliResult<Self> {
        let notify = spec.mode == Mode::Interactive;
        let max_calls = spec.max_calls.unwrap_or(u16::from(notify));
        let concurrency = spec.concurrency.unwrap_or(u8::from(notify));
        if spec.service_id.is_some_and(|id| id != service)
            || !(1..=1000).contains(&max_calls)
            || !(1..=8).contains(&concurrency)
        {
            return Err(INVALID.into());
        }
        let handler = match (notify, spec.handler) {
            (true, None) => Handler::Notify,
            (false, Some(HandlerSpec::Answers { answers })) if !answers.is_empty() => {
                for answer in answers.values() {
                    answer.clone().into_action(NonZeroU64::MIN).validate()?;
                }
                Handler::Answers(answers)
            }
            (
                false,
                Some(HandlerSpec::Exec {
                    executable,
                    sha256,
                    steps,
                    timeout_ms,
                }),
            ) if from_file
                && spec.service_id == Some(service)
                && !steps.is_empty()
                && (100..=30_000).contains(&timeout_ms) =>
            {
                let mut approved = HashSet::new();
                for step in steps {
                    if !valid_id(&step) || !approved.insert(step) {
                        return Err(INVALID.into());
                    }
                }
                Handler::Exec(approved, Executable::open(&executable, sha256, timeout_ms)?)
            }
            _ => return Err(INVALID.into()),
        };
        Ok(Self {
            mode: spec.mode,
            max_calls,
            concurrency,
            handler,
        })
    }

    pub fn preflight(&self, runtime: &RuntimeClient) -> ant_client::Result<()> {
        if let Handler::Answers(answers) = &self.handler {
            for answer in answers.values() {
                runtime.check_action(&answer.clone().into_action(NonZeroU64::MIN))?;
            }
        }
        Ok(())
    }

    pub fn handles(&self, step: &str) -> bool {
        match &self.handler {
            Handler::Notify => false,
            Handler::Answers(answers) => answers.contains_key(step),
            Handler::Exec(steps, _) => steps.contains(step),
        }
    }

    pub async fn invoke(
        &self,
        details: &Details,
        epoch: NonZeroU64,
        until: Instant,
    ) -> ant_client::Result<Action> {
        let step = &details.request.step_id;
        let answer = match &self.handler {
            Handler::Answers(answers) => answers.get(step).ok_or(INVALID)?.clone(),
            Handler::Exec(steps, exec) if steps.contains(step) => {
                exec.invoke(&details.input, until).await?
            }
            _ => return Err(INVALID),
        };
        Ok(answer.into_action(epoch))
    }
}
