//! Render a checked snapshot deterministically. Provider text is data only.

use ant_client::Error;
use serde::Serialize;
use serde_json::{Value, json};

use super::{BLOCKERS, FIELDS, Field, READY, RELEASE, REPORT_VERSION, Run, State, Step, VERSION};

pub(super) struct Report {
    pub body: String,
    pub missing: Vec<Value>,
    pub conflicts: Vec<Conflict>,
}

#[derive(Serialize)]
pub(super) struct Conflict {
    pub field: &'static str,
    pub steps: Vec<&'static str>,
}

// A field is either fully quoted and pinned or explicitly missing. Never cut
// off a qualifier or silently drop an evidence version to fit the draft.
fn answer(step: &Step) -> Result<(&str, String), &str> {
    let text = step
        .output
        .as_ref()
        .map(|v| v.answer.trim())
        .filter(|s| !s.is_empty())
        .ok_or("empty")?;
    let lower = text.to_ascii_lowercase();
    if [
        "bearer ",
        "authorization:",
        "api_key",
        "api-key",
        "access_token",
        "session_token",
        "agentant_token",
        "token=",
        "aart_",
        "password=",
        "private key-----",
    ]
    .iter()
    .any(|hint| lower.contains(*hint))
        || text.contains(['\0', '\u{0085}', '\u{2028}', '\u{2029}'])
        || text
            .chars()
            .any(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
    {
        return Err("withheld");
    }
    let mut quoted = json!(text).to_string();
    for pin in &step.asset_refs {
        quoted.push_str(&format!(
            " [{}/{}@{}]",
            pin.source_id, pin.asset_id, pin.version
        ));
    }
    if quoted.len() > 1_800 {
        return Err("oversize");
    }
    Ok((text, quoted))
}

fn conflicts(answers: &[(&Field, &str)]) -> Vec<Conflict> {
    let mut conflicts = Vec::new();
    for field in [READY, RELEASE, BLOCKERS] {
        let comparable: Vec<_> = answers.iter().filter(|(f, _)| f.metric == field).collect();
        if comparable.windows(2).any(|pair| {
            let (a, b) = (pair[0].1, pair[1].1);
            if field == READY {
                !a.eq_ignore_ascii_case(b)
            } else {
                a != b
            }
        }) {
            conflicts.push(Conflict {
                field,
                steps: comparable.iter().map(|(f, _)| f.id).collect(),
            });
        }
    }
    // Even unanimous readiness is inconsistent with a nonzero Triage blocker count.
    if let Some((triage, _)) = answers.iter().find(|(f, value)| {
        f.capability == "fde.triage"
            && f.metric == BLOCKERS
            && value.parse::<u64>().is_ok_and(|n| n > 0)
    }) {
        let mut steps: Vec<_> = answers
            .iter()
            .filter(|(f, value)| {
                f.metric == READY
                    && (value.eq_ignore_ascii_case("yes")
                        || value.eq_ignore_ascii_case("green")
                        || *value == "是")
            })
            .map(|(f, _)| f.id)
            .collect();
        if !steps.is_empty() {
            steps.push(triage.id);
            conflicts.push(Conflict {
                field: "triage_blocks_delivery",
                steps,
            });
        }
    }
    conflicts
}

pub(super) fn render(run: &Run, period: &str) -> ant_client::Result<Report> {
    if run.status != State::Ready {
        return Err(Error::Protocol);
    }
    let mut answers = Vec::new();
    let mut missing = Vec::new();
    let mut rows = String::new();
    for (f, step) in FIELDS.iter().zip(&run.steps) {
        let response = match step.status.as_str() {
            "result" => answer(step),
            "declined" | "timeout" | "cancelled" | "failed" => Err(step.status.as_str()),
            // An open or uncertain step must never be converted into a default.
            _ => return Err(Error::Protocol),
        };
        rows.push_str(&format!(
            "{} {}@{VERSION} {} ({}): ",
            f.id, f.capability, f.metric, step.request_id
        ));
        match response {
            Ok((raw, quoted)) => {
                answers.push((f, raw));
                rows.push_str(&format!("[result] {quoted}\n"));
            }
            Err(status) => {
                missing.push(json!({"step_id":f.id, "status":status, "default":"待核实"}));
                rows.push_str(&format!("[{status}] [default] 待核实\n"));
            }
        }
    }
    let conflicts = conflicts(&answers);
    let mut body = format!(
        "FDE 周报 {period} | {REPORT_VERSION}\nrun={} revision={}\n\
         有效答复 {}/{}，缺项 {}，冲突 {}。默认值不参与比较，冲突请人工核实。\n",
        run.run_id,
        run.revision,
        answers.len(),
        FIELDS.len(),
        missing.len(),
        conflicts.len()
    );
    for conflict in &conflicts {
        body.push_str(&format!(
            "[conflict] {}: {}\n",
            conflict.field,
            conflict.steps.join(", ")
        ));
    }
    body.push_str(&rows);
    if body.len() > 32_768 {
        return Err(Error::InvalidInput("weekly draft exceeds 32768 bytes"));
    }
    Ok(Report {
        body,
        missing,
        conflicts,
    })
}
