//! Inject a committed authorization change *during* a synthetic external
//! read. No API endpoint, external knowledge service or database admin role.

mod lab;

use ant_application::{
    Error, Result, SessionKey,
    identity::{Command, IdentityStore, Intent},
    reads::{Queries, guarded_read},
};
use ant_postgres::Database;
use uuid::Uuid;

const GROUP: &str = "pd-routing";

async fn disable(db: &Database, owner: &SessionKey, agent: &str) -> Result<()> {
    let command = Command::DisableAgent {
        group_id: GROUP.into(),
        agent_id: agent.into(),
    };
    let intent = Intent::new(command, agent, Uuid::new_v4())?;
    db.apply(owner, intent).await?;
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let options = lab::options("ant_proxy").map_err(|_| Error::Invalid)?;
    let db = Database::connect_with(options).await?;
    let [owner, session]: [String; 2] =
        serde_json::from_reader(std::io::stdin()).map_err(|_| Error::Invalid)?;
    let owner = SessionKey::from_bearer(&owner)?;
    let session = SessionKey::from_bearer(&session)?;

    let before = db.verified_view(&session).await?;
    assert_eq!(before.subject.agent_id, "cache-b");
    let stable = guarded_read(&db, &session, GROUP, async |view| Ok(view.policy_rev)).await?;
    assert_eq!(stable, before.policy_rev);
    let wrong_group = guarded_read(&db, &session, "isolated-lab", async |_| -> Result<()> {
        panic!("out-of-group read reached the source")
    })
    .await;
    assert_eq!(wrong_group, Err(Error::NotFound));

    // The reader stays a member. A different agent leaving changes only
    // the policy revision; comparing session or view IDs alone is unsound.
    let stale = guarded_read(&db, &session, GROUP, async |_| {
        disable(&db, &owner, "review-c").await?;
        Ok("stale")
    })
    .await;
    assert_eq!(stale, Err(Error::NotFound));
    let after = db.verified_view(&session).await?;
    assert_eq!(after.subject, before.subject);
    assert_eq!(after.policy_rev, before.policy_rev + 1);

    let removed = guarded_read(&db, &session, GROUP, async |_| {
        disable(&db, &owner, "cache-b").await?;
        Ok("revoked")
    })
    .await;
    assert_eq!(removed, Err(Error::Unauthenticated));
    Ok(())
}
