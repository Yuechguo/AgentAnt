//! Human confirmation stays in the browser. Each line is flushed so a caller
//! can relay the short code while this process waits, or return and resume.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ant_client::{Client, DeviceAccess, DevicePoll, Enrollment, Error};
use clap::Args;
use serde_json::json;
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use crate::{
    CliError, CliResult, emit,
    identity::now,
    store::{Pending, Store},
};

#[derive(Args)]
pub struct Onboard {
    /// Save the pending request privately, print the browser instructions and exit.
    #[arg(long, conflicts_with = "resume")]
    start_only: bool,
    /// Continue a pending request from this HOME and trusted origin.
    #[arg(long, value_name = "USER_CODE")]
    resume: Option<String>,
}

impl Onboard {
    pub async fn run(
        self,
        client: &Client,
        agent: Option<String>,
        group: Option<String>,
        device: Option<String>,
    ) -> CliResult<u8> {
        let (store, pending, access) = if let Some(code) = self.resume {
            if !Enrollment::valid_user_code(&code) {
                return Err(
                    Error::InvalidInput("expected a 12-character uppercase user code").into(),
                );
            }
            let store = Store::open(client, false)?;
            let pending = store
                .read()?
                .pending
                .into_iter()
                .find(|p| p.enrollment.user_code == code)
                .ok_or(Error::Authentication)?;
            let target = &pending.enrollment;
            if agent.is_some_and(|s| s != target.agent_id)
                || group.is_some_and(|s| s != target.group_id)
                || device.is_some_and(|s| s != target.device_id)
            {
                return Err(
                    Error::InvalidInput("selectors do not match the pending approval").into(),
                );
            }
            (store, pending, None)
        } else {
            let (Some(agent), Some(group)) = (agent, group) else {
                return Err(Error::InvalidInput("onboard requires --agent and --group").into());
            };
            let device = device.as_deref().unwrap_or("desk");
            let store = Store::open(client, true)?;
            store.read()?; // Refuse an unsafe destination before requesting any secret.
            let access = client.device_access().await?;
            let ticket = access
                .start(device, &agent, &group, &Uuid::new_v4().to_string())
                .await?;
            let pending = Pending {
                enrollment: ticket.enrollment,
                device_code: ticket.device_code,
            };
            store.begin(&pending, now()?)?;
            let status = emit(&json!({
                "status":"pending",
                "user_code":pending.enrollment.user_code,
                "verification_uri":format!("{}console/", client.origin()),
                "expires_at":pending.enrollment.expires_at,
                "group":group, "agent":agent, "device":device
            }));
            if status != 0 || self.start_only {
                return Ok(status);
            }
            (store, pending, Some(access))
        };

        let _guard = store.poll_guard(&pending)?;
        let left = remaining(&pending.enrollment)?;
        if left.is_zero() {
            return stop(&store, &pending, "expired");
        }
        // The monotonic timeout includes backoff and in-flight requests, not
        // just the time between polls. The client also checks wall-clock expiry.
        match timeout(left, async {
            let access = match access {
                Some(access) => access,
                None => client.device_access().await?,
            };
            poll(&access, &store, &pending).await
        })
        .await
        {
            Ok(result) => result,
            Err(_) => stop(&store, &pending, "expired"),
        }
    }
}

fn remaining(target: &Enrollment) -> CliResult<Duration> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| CliError::Store)?;
    Ok(Duration::from_secs(target.expires_at).saturating_sub(elapsed))
}

fn stop(store: &Store, pending: &Pending, status: &'static str) -> CliResult<u8> {
    store.finish(pending, None)?;
    let exit = emit(&json!({"status":status}));
    Ok(if exit == 0 { 3 } else { exit })
}

async fn poll(access: &DeviceAccess<'_>, store: &Store, pending: &Pending) -> CliResult<u8> {
    let target = &pending.enrollment;
    let mut waiting = false;
    let mut delay = target.interval_seconds;
    loop {
        sleep(Duration::from_secs(delay)).await;
        let key = Uuid::new_v4().to_string();
        match access.poll(target, &pending.device_code, &key).await {
            Ok(DevicePoll::Pending {}) => {}
            Ok(DevicePoll::WaitingForGroup {}) => {
                if !waiting {
                    let exit = emit(&json!({
                        "status":"waiting_for_group", "group":target.group_id,
                        "expires_at":target.expires_at
                    }));
                    if exit != 0 {
                        return Ok(exit);
                    }
                    waiting = true;
                }
            }
            Ok(DevicePoll::Ready(grant)) => {
                store.finish(pending, Some(&grant))?;
                return Ok(emit(&DevicePoll::Ready(grant)));
            }
            Ok(DevicePoll::Denied {})
            | Err(Error::Http {
                status: 401 | 403, ..
            }) => {
                return stop(store, pending, "denied");
            }
            Err(Error::Authentication | Error::Http { status: 410, .. }) => {
                return stop(store, pending, "expired");
            }
            Err(
                Error::Timeout
                | Error::Transport
                | Error::Http {
                    status: 408 | 429 | 500..=599,
                    ..
                },
            ) => {
                // Back off on this approval only, never start a second request.
                delay = (delay * 2).min(30);
                continue;
            }
            Err(error) => return Err(error.into()),
        }
        delay = target.interval_seconds;
    }
}
