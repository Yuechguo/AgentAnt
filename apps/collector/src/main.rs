//! Synthetic-only source-side collector. No inbound listener or Owner credentials.
#![forbid(unsafe_code)]

mod git;
mod ingest;
mod local;
mod summary;

use std::process::ExitCode;

use ant_ports::Error;
use clap::{Parser, Subcommand, error::ErrorKind};
use local::{Input, Purpose, Snapshot};
use serde_json::{Value, json};

#[derive(Parser)]
#[command(
    version,
    about = "Read synthetic sources. Preview, reconcile and upload use the dedicated ingest listener."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Local metadata and destination limits only; no HTTP or credentials.
    Scan(Input),
    /// Search the selected live documents locally; no indexing or upload.
    Query {
        #[command(flatten)]
        input: Input,
        #[arg(long)]
        text: String,
    },
    /// Compare a published revision to the authoritative local ref, once.
    Changes {
        #[command(flatten)]
        input: Input,
        #[arg(long)]
        since: String,
        /// Optional change notification. Must match the current registered ref.
        #[arg(long)]
        event: Option<String>,
    },
    /// Propose changed metadata for an opted-in Git binding; never approve or upload bytes.
    Reconcile {
        #[command(flatten)]
        input: Input,
        /// A trusted site's push hint. The local main ref must still agree.
        #[arg(long, conflicts_with = "interval_seconds")]
        event: Option<String>,
        /// Repeat after each successful check. Stop at the first error or withdrawal.
        #[arg(long, value_parser = clap::value_parser!(u64).range(5..=86400))]
        interval_seconds: Option<u64>,
    },
    /// Claim one preview and submit the selected metadata only.
    Preview(Input),
    /// Claim one approved run, verify its manifest and stage missing batches.
    Upload(Input),
}

enum Failure {
    Local(Error),
    Ingest(&'static str),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Local(error)
    }
}

impl Failure {
    fn code(&self) -> &'static str {
        match self {
            Self::Ingest(code) => code,
            Self::Local(Error::Denied) => "permission_denied",
            Self::Local(Error::StaleBatch) => "revision_changed",
            Self::Local(Error::Integrity) => "integrity",
            Self::Local(Error::Unavailable | Error::DeadlineExceeded | Error::Cancelled) => {
                "source_unavailable"
            }
            Self::Local(_) => "invalid_input",
        }
    }
}

type Result<T> = std::result::Result<T, Failure>;

async fn execute(command: Command) -> Result<Value> {
    Ok(match command {
        Command::Scan(input) => Snapshot::open(&input, Purpose::Local)?.scan()?,
        Command::Query { input, text } => Snapshot::open(&input, Purpose::Local)?.query(&text)?,
        Command::Changes {
            input,
            since,
            event,
        } => {
            let purpose = Purpose::Compare {
                since: &since,
                event: event.as_deref(),
            };
            Snapshot::open(&input, purpose)?.changes(&since)?
        }
        Command::Reconcile {
            input,
            event,
            interval_seconds,
        } => loop {
            let result = ingest::reconcile(&input, event.as_deref()).await?;
            let Some(seconds) = interval_seconds else {
                break result;
            };
            println!("{result}");
            tokio::time::sleep(std::time::Duration::from_secs(seconds)).await;
        },
        Command::Preview(input) => ingest::preview(&input).await?,
        Command::Upload(input) => ingest::upload(&input).await?,
    })
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) => {
            let _ = e.print();
            return ExitCode::SUCCESS;
        }
        Err(_) => {
            eprintln!("{}", json!({"error":"invalid_arguments"}));
            return ExitCode::from(2);
        }
    };
    match execute(cli.command).await {
        Ok(result) => {
            println!("{result}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{}", json!({"error": error.code()}));
            ExitCode::FAILURE
        }
    }
}
