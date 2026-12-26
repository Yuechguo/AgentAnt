//! Exercise the SQLx migrations only against a new, empty lab database.
//! This example accepts neither a connection URL nor a production database name.

mod lab;

use ant_postgres::MIGRATOR;
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

/// A G0 binding is evidence of membership, never of administrative authority.
/// Check the populated upgrade before discarding this entire synthetic schema.
async fn check_backfill(db: &mut PgConnection) -> Result<(), Box<dyn std::error::Error>> {
    MIGRATOR.undo(&mut *db, 1).await?;
    sqlx::query(
        "INSERT INTO group_agents (workspace_id,group_id,agent_id,owner_id,membership_epoch,active)
         VALUES ('old','team','one','a',1,false), ('old','team','one','a',2,true),
                ('old','team','two','b',1,false)",
    )
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO sessions (token_hash,workspace_id,group_id,agent_id,membership_epoch,expires_at)
         VALUES (decode(repeat('00',32),'hex'),'old','team','one',2,now()+interval '1 hour')",
    )
    .execute(&mut *db)
    .await?;
    // Neither the sender's newer active epoch nor the recipient's deactivation
    // can change who participated in an old private exchange.
    let thread_id = Uuid::new_v4();
    let question = Uuid::new_v4();
    for (sender, recipient, id, parent) in [
        ("one", "two", question, None),
        ("two", "one", Uuid::new_v4(), Some(question)),
    ] {
        sqlx::query(
            "WITH mail AS (
                INSERT INTO messages (workspace_id,group_id,message_id,thread_id,from_agent_id,
                                      from_epoch,key_hash,kind,body,reply_to)
                VALUES ('old','team',$1,$2,$3,1,decode(repeat('01',32),'hex'),'info','fixture',$4)
                RETURNING message_id
             )
             INSERT INTO deliveries (workspace_id,group_id,message_id,agent_id,membership_epoch,seq)
             SELECT 'old','team',message_id,$5,1,1 FROM mail",
        )
        .bind(id)
        .bind(thread_id)
        .bind(sender)
        .bind(parent)
        .bind(recipient)
        .execute(&mut *db)
        .await?;
    }
    MIGRATOR.run(&mut *db).await?;
    let effective = sqlx::query_as::<_, (String, String, i64)>(
        "SELECT m.role,a.agent_id,a.membership_epoch
           FROM current_members m JOIN current_bindings a USING (workspace_id,group_id,owner_id,owner_epoch)
           JOIN current_sessions s USING (workspace_id,group_id,agent_id,membership_epoch)
          WHERE s.login_id IS NULL",
    )
    .fetch_all(&mut *db)
    .await?;
    assert_eq!(effective, [("member".into(), "one".into(), 2)]);
    let counts = sqlx::query_as::<_, (i64, i64, i64)>(
        "SELECT (SELECT count(*) FROM agents), (SELECT count(*) FROM current_members),
                (SELECT count(*) FROM current_bindings)",
    )
    .fetch_one(&mut *db)
    .await?;
    assert_eq!(counts, (2, 1, 1));
    for pass in 0..2 {
        if pass == 1 {
            MIGRATOR.undo(&mut *db, 3).await?;
            MIGRATOR.run(&mut *db).await?;
        }
        let history = sqlx::query_as::<_, (String, String, i64)>(
            "SELECT m.from_agent_id,m.to_agent_id,d.membership_epoch
               FROM messages m JOIN deliveries d USING (workspace_id,group_id,thread_id,message_id)
               JOIN threads t USING (workspace_id,group_id,thread_id)
              WHERE m.thread_id=$1 AND t.scope='agent' AND t.member_count=2
                AND m.to_agent_id=d.agent_id AND (m.message_id=$2 OR m.reply_to=$2)
              ORDER BY 1",
        )
        .bind(thread_id)
        .bind(question)
        .fetch_all(&mut *db)
        .await?;
        assert_eq!(
            history,
            [
                ("one".into(), "two".into(), 1),
                ("two".into(), "one".into(), 1)
            ]
        );
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = lab::options("lab_admin")?;
    let mut db = PgConnection::connect_with(&options).await?;
    let tables = "SELECT count(*) FROM pg_tables WHERE schemaname='public'";
    if sqlx::query_scalar::<_, i64>(tables)
        .fetch_one(&mut db)
        .await?
        != 0
    {
        return Err("Refusing to reverse migrations on an existing schema".into());
    }
    MIGRATOR.run(&mut db).await?;
    let installed = sqlx::query_scalar::<_, i64>(tables)
        .fetch_one(&mut db)
        .await?;
    assert!(installed > 1);
    check_backfill(&mut db).await?;
    MIGRATOR.undo(&mut db, 0).await?;
    // SQLx retains just its own migration ledger.
    assert_eq!(
        sqlx::query_scalar::<_, i64>(tables)
            .fetch_one(&mut db)
            .await?,
        1
    );
    MIGRATOR.run(&mut db).await?;
    MIGRATOR.run(&mut db).await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(tables)
            .fetch_one(&mut db)
            .await?,
        installed
    );
    println!(
        "SQLx: populated G0 upgrade, direct thread rollback/re-upgrade and empty cycle verified"
    );
    Ok(())
}
