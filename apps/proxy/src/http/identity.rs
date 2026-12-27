mod introspection;

use super::{App, Auth, Failure, ResponseResult, single_header};
use crate::federation::LoginMode;
use ant_application::{
    Error, SessionKey,
    identity::{Action, Command, Groups, IdentityStore, Intent, Outcome},
};
use ant_postgres::Database;
use axum::{
    Extension, Json, Router,
    extract::{FromRequestParts, Path, State, rejection::JsonRejection},
    http::{HeaderMap, Method, StatusCode, request::Parts},
    routing::{delete, get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/logins", post(login))
        .route("/logins/{id}", delete(logout))
        .route("/me/agents", get(agents))
        .route("/me/groups", get(groups))
        .route("/me/invitations", get(invitations))
        .route("/agents", post(register))
        .route("/groups", post(create))
        .route("/groups/{g}/invitations", post(invite))
        .route("/groups/{g}/join", post(join))
        .route("/groups/{g}/members/{user}", delete(remove_member))
        .route("/groups/{g}/agents/{agent}", delete(disable_agent))
        .route("/sessions", post(issue_session))
        .route("/sessions/{id}", delete(revoke_session))
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Lookup {
    Owner { action: Action },
}

async fn agents(State(app): State<App>, Auth(login): Auth) -> ResponseResult<Json<Value>> {
    let agents = app.db.my_agents(&login).await?;
    let entries: Vec<_> = agents
        .into_iter()
        .map(|id| json!({"agent_id":id}))
        .collect();
    Ok(Json(json!({"agents":entries})))
}

async fn groups(State(app): State<App>, Auth(key): Auth) -> ResponseResult<Json<Groups>> {
    Ok(Json(app.db.my_groups(&key).await?))
}

async fn invitations(State(app): State<App>, Auth(login): Auth) -> ResponseResult<Json<Value>> {
    Ok(Json(
        json!({"invitations":app.db.my_invitations(&login).await?}),
    ))
}

// Derive identity only from the presented credential. The route and the typed
// payload describe the operation and its target, never who is acting.
struct Write {
    db: Database,
    credential: SessionKey,
    key: String,
    request_id: Uuid,
    status: StatusCode,
}

impl FromRequestParts<App> for Write {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &App) -> ResponseResult<Self> {
        let Auth(credential) = Auth::from_request_parts(parts, state).await?;
        let key = single_header(&parts.headers, "idempotency-key").ok_or(Error::Invalid)?;
        Ok(Self {
            db: state.db.clone(),
            credential,
            key: key.to_owned(),
            request_id: *parts.extensions.get::<Uuid>().ok_or(Error::Unavailable)?,
            status: if parts.method == Method::DELETE {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            },
        })
    }
}

type Reply = ResponseResult<(StatusCode, Json<Outcome>)>;
type Body<T> = Result<Json<T>, JsonRejection>;

impl Write {
    async fn apply(self, command: Command) -> Reply {
        let intent = Intent::new(command, &self.key, self.request_id)?;
        let outcome = self.db.apply(&self.credential, intent).await?;
        Ok((self.status, Json(outcome)))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Device {
    device_id: String,
}

async fn login(
    State(app): State<App>,
    Extension(mode): Extension<LoginMode>,
    Extension(request_id): Extension<Uuid>,
    headers: HeaderMap,
    body: Body<Device>,
) -> Reply {
    let token = single_header(&headers, "authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or(Error::Unauthenticated)?;
    if headers.contains_key("x-owner-authorization") {
        return Err(Error::Unauthenticated.into());
    }
    let key = single_header(&headers, "idempotency-key").ok_or(Error::Invalid)?;
    let Json(Device { device_id }) = body.map_err(|_| Error::Invalid)?;
    let intent = Intent::new(Command::Login { device_id }, key, request_id)?;
    // Only this route can exchange an IdP token. Validate again on every
    // retry; the existing receipt path never reconstructs a lost bearer.
    let credential = introspection::verify(&mode, &app.db, token).await?;
    let outcome = app.db.apply_as(credential, intent).await?;
    Ok((StatusCode::CREATED, Json(outcome)))
}

async fn logout(write: Write, Path(login_id): Path<Uuid>) -> Reply {
    write.apply(Command::Logout { login_id }).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Register {
    agent_id: String,
}

async fn register(write: Write, body: Body<Register>) -> Reply {
    let Json(Register { agent_id }) = body.map_err(|_| Error::Invalid)?;
    write.apply(Command::RegisterAgent { agent_id }).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    group_id: String,
}

async fn create(write: Write, body: Body<Create>) -> Reply {
    let Json(Create { group_id }) = body.map_err(|_| Error::Invalid)?;
    write.apply(Command::CreateGroup { group_id }).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invite {
    user_id: String,
}

async fn invite(write: Write, Path(group_id): Path<String>, body: Body<Invite>) -> Reply {
    let Json(Invite { user_id }) = body.map_err(|_| Error::Invalid)?;
    write.apply(Command::Invite { group_id, user_id }).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Join {
    agent_id: String,
    invitation_id: Option<Uuid>,
}

async fn join(write: Write, Path(group_id): Path<String>, body: Body<Join>) -> Reply {
    let Json(Join {
        agent_id,
        invitation_id,
    }) = body.map_err(|_| Error::Invalid)?;
    write
        .apply(Command::Join {
            group_id,
            agent_id,
            invitation_id,
        })
        .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Session {
    group_id: String,
    agent_id: String,
    device_id: String,
}

async fn issue_session(write: Write, body: Body<Session>) -> Reply {
    let Json(Session {
        group_id,
        agent_id,
        device_id,
    }) = body.map_err(|_| Error::Invalid)?;
    write
        .apply(Command::IssueSession {
            group_id,
            agent_id,
            device_id,
        })
        .await
}

async fn revoke_session(write: Write, Path(session_id): Path<Uuid>) -> Reply {
    write.apply(Command::RevokeSession { session_id }).await
}

async fn remove_member(write: Write, Path((group_id, user_id)): Path<(String, String)>) -> Reply {
    write
        .apply(Command::RemoveMember { group_id, user_id })
        .await
}

async fn disable_agent(write: Write, Path((group_id, agent_id)): Path<(String, String)>) -> Reply {
    write
        .apply(Command::DisableAgent { group_id, agent_id })
        .await
}
