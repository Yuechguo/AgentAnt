use std::{
    env,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use ant_client::{
    Client, Error, Login, LoginReceipt, OwnerReceipt, SessionInfo, temporary_id, valid_id,
};
use clap::{Args, Subcommand};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    CliError, CliResult, emit,
    store::{Profile, Saved, Store, TemporaryStore, input, proof},
};

#[derive(Args, Default, PartialEq)]
pub struct Selection {
    /// Select a server. Must match the configured HTTPS or intranet HTTP origin.
    #[arg(long, global = true)]
    server: Option<String>,
    #[arg(long, global = true)]
    workspace: Option<String>,
    /// Select an Owner by ID, not by local username.
    #[arg(long, global = true)]
    owner: Option<String>,
    /// Required at login; defaults to desk for a new onboard request.
    #[arg(long, global = true)]
    device: Option<String>,
    /// Select a particular login if the same device has several.
    #[arg(long, global = true)]
    login: Option<Uuid>,
    /// Agent to join/issue for, or the acting Agent (not a recipient).
    #[arg(long = "agent", global = true, value_name = "AGENT")]
    acting_agent: Option<String>,
    /// Scope a session, e.g. for watch.
    #[arg(long = "group", global = true, value_name = "GROUP")]
    scope_group: Option<String>,
    /// Use exactly this previously issued session.
    #[arg(long, global = true)]
    session: Option<Uuid>,
    /// Explicitly confirm this Owner operation with the issuing login ID (never a token).
    #[arg(long, global = true, value_name = "LOGIN_ID")]
    confirm_owner: Option<Uuid>,
}

impl Selection {
    fn registered(&self) -> bool {
        self.workspace.is_some()
            || self.owner.is_some()
            || self.device.is_some()
            || self.login.is_some()
            || self.session.is_some()
            || self.confirm_owner.is_some()
    }
}

#[derive(Subcommand)]
pub enum Identity {
    /// Request browser approval for --agent and --group. Set AGENTANT_TRUSTED_ORIGIN
    /// (HTTPS) or AGENTANT_INTRANET_HTTP_ORIGIN (private IPv4 HTTP).
    Onboard(crate::onboard::Onboard),
    /// Exchange a private, single-line credential for a device login.
    Login {
        /// Synthetic proof for a loopback HTTP lab only.
        #[arg(
            long,
            required_unless_present = "access_token_file",
            conflicts_with = "access_token_file"
        )]
        proof_file: Option<PathBuf>,
        /// Enterprise IdP access token for a pinned HTTPS service only.
        #[arg(long)]
        access_token_file: Option<PathBuf>,
        #[arg(long)]
        key: Option<String>,
    },
    /// Discover current bindings. Reuse or issue one session; never register, join or approve.
    Init {
        #[arg(long)]
        key: Option<String>,
    },
    /// End an Owner login, or disconnect a browser-approved device with --session.
    Logout {
        #[arg(long)]
        key: Option<String>,
    },
    /// List the Owner's registered Agents.
    Agents,
    /// List the Owner's pending group invitations.
    Invitations,
    /// Register an Agent owned by the logged-in person.
    #[command(subcommand)]
    Agent(Agent),
    /// Manage groups as the logged-in person, or use an explicit Agent grant.
    #[command(subcommand)]
    Group(Group),
    /// Issue or revoke an Agent session.
    #[command(subcommand)]
    Session(Session),
}

#[derive(Subcommand)]
pub enum Agent {
    Register {
        agent: String,
        #[arg(long)]
        key: String,
    },
}

#[derive(Subcommand)]
pub enum Group {
    Create {
        group: String,
        #[arg(long)]
        key: String,
    },
    /// Use --session and the Owner's one-group grant, without an Owner credential.
    CreateDelegated {
        group: String,
        #[arg(long, value_name = "GRANT_ID")]
        grant: Uuid,
        #[arg(long)]
        key: String,
    },
    Invite {
        group: String,
        user: String,
        #[arg(long)]
        key: String,
    },
    /// Join with --agent; first-time invitees must supply --invitation.
    Join {
        group: String,
        #[arg(long, visible_alias = "invitation-id")]
        invitation: Option<Uuid>,
        #[arg(long)]
        key: String,
    },
    RemoveMember {
        group: String,
        user: String,
        #[arg(long)]
        key: String,
    },
    DisableAgent {
        group: String,
        agent: String,
        #[arg(long)]
        key: String,
    },
}

#[derive(Subcommand)]
pub enum Session {
    /// Issue and save a group session for --agent on this login's device.
    Issue {
        group: String,
        #[arg(long)]
        key: String,
    },
    Revoke {
        id: Uuid,
        #[arg(long)]
        key: String,
    },
}

pub struct Context {
    pub base: Client,
    legacy: bool,
    select: Selection,
}

struct Selected {
    login: Option<Saved<Login>>,
    session: Saved<ant_client::Session>,
}

pub struct Bound {
    pub client: Client,
    pub group: String,
    pub agent: String,
    pub proof: Option<Client>,
    session: Option<Uuid>,
}

impl Bound {
    pub async fn verify(&self) -> CliResult<SessionInfo> {
        let current = self.client.session_info().await?;
        if current.agent_id != self.agent
            || current.group_id != self.group
            || self.session.is_some_and(|id| id != current.session_id)
        {
            return Err(Error::Authentication.into());
        }
        Ok(current)
    }
}

fn choose<T>(mut items: Vec<T>, describe: impl Fn(&T) -> Value) -> CliResult<T> {
    if items.len() > 1 {
        return Err(CliError::Selection(items.iter().map(describe).collect()));
    }
    items.pop().ok_or(Error::Authentication.into())
}

fn matches(want: &Option<String>, actual: &str) -> bool {
    want.as_deref().is_none_or(|s| s == actual)
}

pub(super) fn now() -> CliResult<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| CliError::Store)?
        .as_secs())
}

fn key_or_new(key: Option<String>) -> String {
    key.unwrap_or_else(|| Uuid::new_v4().to_string())
}

fn access_token(path: &Path) -> CliResult<String> {
    let invalid = Error::InvalidInput("expected one access token in a private file");
    if path == Path::new("-") {
        return Err(invalid.into());
    }
    let text = input(path)?;
    let value = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(&text);
    let unpadded = value.trim_end_matches('=');
    if value.starts_with("aart_")
        || !(32..=4096).contains(&value.len())
        || unpadded.is_empty()
        || !unpadded
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~+/".contains(&b))
    {
        return Err(invalid.into());
    }
    Ok(value.to_owned())
}

impl Context {
    pub fn new(select: Selection) -> CliResult<Self> {
        let legacy = env::var_os("AGENTANT_TOKEN").is_some();
        if legacy && select != Selection::default() {
            return Err(Error::InvalidInput(
                "unset AGENTANT_TOKEN before selecting an identity or server",
            )
            .into());
        }
        for value in [
            &select.workspace,
            &select.owner,
            &select.device,
            &select.acting_agent,
            &select.scope_group,
        ]
        .into_iter()
        .flatten()
        {
            if !valid_id(value) {
                return Err(Error::InvalidInput("invalid identity selector").into());
            }
        }
        let base = Client::from_env_at(select.server.as_deref())?;
        Ok(Self {
            base,
            legacy,
            select,
        })
    }

    pub fn owner_scope(&self) -> bool {
        !self.legacy
            && self.select.session.is_none()
            && self.select.confirm_owner.is_none()
            && self.select.acting_agent.is_none()
            && self.select.scope_group.is_none()
    }

    fn matches_login(&self, m: &Login) -> bool {
        matches(&self.select.workspace, &m.workspace_id)
            && matches(&self.select.owner, &m.owner_id)
            && matches(&self.select.device, &m.device_id)
            && self.select.login.is_none_or(|id| id == m.login_id)
    }

    fn choose_profile(&self, profiles: Vec<Profile>, now: u64) -> CliResult<Profile> {
        // A group or Agent name alone must not switch the Owner or device.
        let candidates = profiles
            .into_iter()
            .filter(|p| {
                let m = &p.login.metadata;
                self.matches_login(m)
                    && m.expires_at > now
                    && self
                        .select
                        .session
                        .is_none_or(|id| p.sessions.iter().any(|s| s.metadata.session_id == id))
            })
            .collect();
        choose(candidates, |p| json!(p.login.metadata))
    }

    fn profile(&self) -> CliResult<(Store, Profile)> {
        let store = Store::open(&self.base, false)?;
        let profile = self.choose_profile(store.read()?.profiles, now()?)?;
        Ok((store, profile))
    }

    fn owner(&self) -> CliResult<(Client, Login, Store)> {
        if !self.owner_scope() {
            return Err(Error::InvalidInput(
                "use an Owner login without Agent session selectors or AGENTANT_TOKEN",
            )
            .into());
        }
        let (store, p) = self.profile()?;
        Ok((
            self.base.with_token(&p.login.token)?,
            p.login.metadata,
            store,
        ))
    }

    pub fn owner_client(&self) -> CliResult<Client> {
        Ok(self.owner()?.0)
    }

    pub fn anonymous(&self) -> CliResult<&Client> {
        if self.legacy
            || self.select.registered()
            || self.select.acting_agent.is_some()
            || self.select.scope_group.is_some()
            || !self.base.supports_onboarding()
        {
            return Err(Error::InvalidInput(
                "use AGENTANT_TRUSTED_ORIGIN or AGENTANT_INTRANET_HTTP_ORIGIN without identity selectors",
            ).into());
        }
        Ok(&self.base)
    }

    // Only the mail command family opts in. Never implicitly promote a
    // temporary identity to an Owner, session, listener or automation scope.
    pub async fn temporary_client(&self, group: Option<&str>) -> CliResult<Option<Client>> {
        let Some(agent) = self
            .select
            .acting_agent
            .as_deref()
            .filter(|s| temporary_id(s))
        else {
            return Ok(None);
        };
        if !self.base.supports_onboarding() {
            return Ok(None);
        }
        let Some(identity) = TemporaryStore::open(&self.base, false)?.select(agent)? else {
            return Ok(None); // an older registered Agent may have a similarly shaped ID
        };
        if self.select.registered() {
            return Err(Error::InvalidInput(
                "temporary Agents cannot use login or session selectors",
            )
            .into());
        }
        let actual = &identity.participant.group_id;
        if !matches(&self.select.scope_group, actual) || group.is_some_and(|g| g != actual) {
            return Err(Error::Authentication.into());
        }
        Ok(Some(self.base.group_access().await?.connect(identity)?))
    }

    // Preserve every existing Owner/session selection. If none was available,
    // show local addresses without choosing one or echoing profile text.
    fn mail_selection<T>(&self, result: CliResult<T>, group: Option<&str>) -> CliResult<T> {
        if matches!(result, Err(CliError::Client(Error::Authentication)))
            && self.base.supports_onboarding()
            && self.select.acting_agent.is_none()
            && !self.select.registered()
        {
            let group = group.or(self.select.scope_group.as_deref());
            let options = TemporaryStore::open(&self.base, false)?.options(group)?;
            if !options.is_empty() {
                return Err(CliError::Discovery(json!({
                    "code":"selection_required","options":options,
                    "safe_message":"select a local temporary identity with --agent ID"
                })));
            }
        }
        result
    }

    pub async fn mail_client(&self, group: Option<&str>) -> CliResult<Client> {
        match self.temporary_client(group).await? {
            Some(client) => Ok(client),
            None => self.mail_selection(self.session(group), group),
        }
    }

    pub async fn mail_bound(&self, group: Option<&str>) -> CliResult<Bound> {
        let Some(client) = self.temporary_client(group).await? else {
            return self.mail_selection(self.bound(group).await, group);
        };
        let me = client.temporary().ok_or(Error::Authentication)?;
        Ok(Bound {
            group: me.group_id.clone(),
            agent: me.agent_id.clone(),
            client,
            proof: None,
            session: None,
        })
    }

    fn selected(&self, group: Option<&str>) -> CliResult<Selected> {
        if group.is_some_and(|g| !valid_id(g) || !matches(&self.select.scope_group, g)) {
            return Err(Error::InvalidInput("invalid or conflicting group").into());
        }
        let data = Store::open(&self.base, false)?.read()?;
        let now = now()?;
        // Browser-approved sessions are opt-in by ID. Never use the inert
        // parent login_id to select an Owner, even on a shared origin.
        let (login, sessions) = if let Some(device) = data
            .devices
            .into_iter()
            .find(|d| Some(d.metadata.session_id) == self.select.session)
        {
            let m = device.metadata;
            if self.select.login.is_some()
                || !matches(&self.select.workspace, &m.workspace_id)
                || !matches(&self.select.owner, &m.owner_id)
                || !matches(&self.select.device, &m.device_id)
            {
                return Err(Error::Authentication.into());
            }
            (
                None,
                vec![Saved {
                    metadata: m.into(),
                    token: device.token,
                }],
            )
        } else {
            let profile = self.choose_profile(data.profiles, now)?;
            (Some(profile.login), profile.sessions)
        };
        let sessions = sessions
            .into_iter()
            .filter(|s| {
                let m = &s.metadata;
                m.expires_at > now
                    && group.is_none_or(|g| g == m.group_id)
                    && matches(&self.select.scope_group, &m.group_id)
                    && matches(&self.select.acting_agent, &m.agent_id)
                    && self.select.session.is_none_or(|id| id == m.session_id)
            })
            .collect();
        let session = choose(sessions, |s| json!(s.metadata))?;
        Ok(Selected { login, session })
    }

    pub fn session(&self, group: Option<&str>) -> CliResult<Client> {
        if self.select.confirm_owner.is_some() {
            return Err(
                Error::InvalidInput("unexpected Owner confirmation for this operation").into(),
            );
        }
        if self.legacy {
            return Ok(self.base.clone());
        }
        Ok(self.base.with_token(&self.selected(group)?.session.token)?)
    }

    pub async fn bound(&self, group: Option<&str>) -> CliResult<Bound> {
        if self.legacy {
            let binding = choose(self.base.groups().await?.groups, |g| json!(g))?;
            if group.is_some_and(|g| g != binding.group_id) {
                return Err(Error::Authentication.into());
            }
            return Ok(Bound {
                client: self.base.clone(),
                group: binding.group_id,
                agent: binding.agent_id,
                proof: None,
                session: None,
            });
        }
        let Selected { login, session: s } = self.selected(group)?;
        let proof = match (self.select.confirm_owner, login) {
            (None, _) => None,
            (Some(id), Some(login)) if id == login.metadata.login_id => {
                Some(self.base.with_token(&login.token)?)
            }
            _ => return Err(Error::OwnerRequired.into()),
        };
        Ok(Bound {
            client: self.base.with_token(&s.token)?,
            group: s.metadata.group_id,
            agent: s.metadata.agent_id,
            proof,
            session: Some(s.metadata.session_id),
        })
    }

    pub async fn whoami(&self) -> CliResult<Value> {
        if let Some(client) = self.temporary_client(None).await? {
            return Ok(json!(client.participant().await?));
        }
        if self.owner_scope() {
            let (_, profile) = self.mail_selection(self.profile(), None)?;
            let now = now()?;
            if !profile.sessions.iter().any(|s| s.metadata.expires_at > now) {
                self.base.with_token(&profile.login.token)?.agents().await?;
                let mut info = json!(profile.login.metadata);
                info["server"] = json!(self.base.origin());
                info["api_version"] = json!("1");
                info["next"] = json!("init");
                return Ok(info);
            }
        }
        let scope = self.mail_selection(self.bound(None).await, None)?;
        let mut info = json!(scope.verify().await?);
        info["server"] = json!(self.base.origin());
        info["api_version"] = json!("1");
        Ok(info)
    }

    async fn init(&self, key: Option<String>) -> CliResult<u8> {
        if self.legacy || self.select.confirm_owner.is_some() {
            return Err(Error::InvalidInput("init requires a local Owner login").into());
        }
        let (store, profile) = self.profile()?;
        let login = &profile.login.metadata;
        let owner = self.base.with_token(&profile.login.token)?;
        owner.capabilities().await?.require("identity")?;
        let agents = owner.agents().await?.agents;
        let invitations = owner.invitations().await?.invitations;
        let groups = owner.owner_groups().await?.groups;
        let now = now()?;
        let available: Vec<_> = groups
            .iter()
            .filter(|binding| {
                matches(&self.select.scope_group, &binding.group_id)
                    && matches(&self.select.acting_agent, &binding.agent_id)
                    && agents.iter().any(|a| a.agent_id == binding.agent_id)
                    && self.select.session.is_none_or(|id| {
                        profile.sessions.iter().any(|saved| {
                            let s = &saved.metadata;
                            s.session_id == id
                                && s.expires_at > now
                                && s.agent_id == binding.agent_id
                                && s.group_id == binding.group_id
                                && s.membership_epoch == binding.membership_epoch
                        })
                    })
            })
            .collect();
        let [binding] = available.as_slice() else {
            return Err(CliError::Discovery(json!({
                "code":"selection_required","options":available,"agents":agents,
                "invitations":invitations,"safe_message":"select an existing Agent and group; joining is separate",
                "next":"init --agent AGENT --group GROUP"
            })));
        };
        let existing: Vec<_> = profile
            .sessions
            .iter()
            .filter(|saved| {
                let s = &saved.metadata;
                s.expires_at > now
                    && s.group_id == binding.group_id
                    && s.agent_id == binding.agent_id
                    && s.membership_epoch == binding.membership_epoch
                    && self.select.session.is_none_or(|id| id == s.session_id)
            })
            .collect();
        let mut data = if existing.is_empty() {
            let receipt = owner
                .issue_session(
                    &binding.group_id,
                    &binding.agent_id,
                    &login.device_id,
                    &key_or_new(key),
                )
                .await?;
            let OwnerReceipt::Issued(grant) = &receipt else {
                return Err(Error::Protocol.into());
            };
            if grant.token().is_none()
                || grant.metadata.membership_epoch != binding.membership_epoch
            {
                // A receipt-only replay on another device must never become a local login.
                return Err(Error::Authentication.into());
            }
            store.issue(login.login_id, grant)?;
            json!(receipt)
        } else {
            let saved = choose(existing, |s| json!(s.metadata))?;
            let live = self.base.with_token(&saved.token)?.groups().await?;
            if !matches!(live.groups.as_slice(), [b] if b.group_id == binding.group_id
                    && b.agent_id == binding.agent_id && b.membership_epoch == binding.membership_epoch)
            {
                return Err(Error::Authentication.into());
            }
            let mut data = json!(saved.metadata);
            data["status"] = json!("selected");
            data
        };
        data["workspace_id"] = json!(login.workspace_id);
        data["owner_id"] = json!(login.owner_id);
        data["api_version"] = json!("1");
        data["agents"] = json!(agents);
        data["groups"] = json!(groups);
        data["invitations"] = json!(invitations);
        data["next"] = json!("status --session SESSION_ID");
        Ok(emit(&data))
    }

    async fn login(
        &self,
        proof_file: Option<&Path>,
        access_token_file: Option<&Path>,
        key: Option<String>,
    ) -> CliResult<u8> {
        if !self.owner_scope() || self.select.login.is_some() {
            return Err(
                Error::InvalidInput("login does not accept a login or session selector").into(),
            );
        }
        let device = self
            .select
            .device
            .as_deref()
            .ok_or(Error::InvalidInput("login requires --device"))?;
        // Decide the trust domain before opening either credential file.
        let credential = match (self.base.is_https(), proof_file, access_token_file) {
            (false, Some(path), None) if !self.base.is_intranet_http() => proof(path)?,
            (true, None, Some(path)) => access_token(path)?,
            _ => return Err(Error::InvalidInput(
                "use --proof-file only for the lab or --access-token-file only for trusted HTTPS",
            )
            .into()),
        };
        let client = self.base.with_token(&credential)?;
        let store = Store::open(&self.base, true)?;
        store.read()?; // Refuse an unsafe destination before requesting a grant.
        let receipt = client.login(device, &key_or_new(key)).await?;
        if let LoginReceipt::LoggedIn(g) = &receipt {
            if !self.matches_login(&g.metadata)
                || g.token().is_some_and(|s| s.contains(&credential))
            {
                return Err(Error::Authentication.into());
            }
            store.login(g)?;
        }
        Ok(emit(&receipt))
    }

    // For join and issue only, --agent is the target of an Owner operation.
    fn take_target(&mut self) -> CliResult<String> {
        self.select
            .acting_agent
            .take()
            .ok_or(Error::InvalidInput("this operation requires --agent").into())
    }

    pub async fn run(mut self, command: Identity) -> CliResult<u8> {
        let receipt = match command {
            Identity::Onboard(command) => {
                let s = self.select;
                if !self.base.supports_onboarding()
                    || s.workspace.is_some()
                    || s.owner.is_some()
                    || s.login.is_some()
                    || s.session.is_some()
                    || s.confirm_owner.is_some()
                {
                    return Err(Error::InvalidInput(
                        "onboard requires AGENTANT_TRUSTED_ORIGIN or AGENTANT_INTRANET_HTTP_ORIGIN without Owner or session selectors",
                    ).into());
                }
                return command
                    .run(&self.base, s.acting_agent, s.scope_group, s.device)
                    .await;
            }
            Identity::Login {
                proof_file,
                access_token_file,
                key,
            } => {
                return self
                    .login(proof_file.as_deref(), access_token_file.as_deref(), key)
                    .await;
            }
            Identity::Init { key } => return self.init(key).await,
            Identity::Logout { key } => {
                if let Some(id) = self.select.session {
                    let selected = self.selected(None)?;
                    if selected.login.is_some() || self.select.confirm_owner.is_some() {
                        return Err(Error::InvalidInput(
                            "logout with --session requires a browser-approved device only",
                        )
                        .into());
                    }
                    self.base
                        .with_token(&selected.session.token)?
                        .disconnect_device(&key_or_new(key))
                        .await?;
                    Store::open(&self.base, false)?.disconnect(id)?;
                    return Ok(emit(&json!({"status":"disconnected"})));
                }
                let (client, login, store) = self.owner()?;
                let receipt = client.logout(login.login_id, &key_or_new(key)).await?;
                store.logout(login.login_id)?;
                return Ok(emit(&receipt));
            }
            Identity::Agents => return Ok(emit(&self.owner_client()?.agents().await?)),
            Identity::Invitations => return Ok(emit(&self.owner_client()?.invitations().await?)),
            Identity::Agent(Agent::Register { agent, key }) => {
                self.owner_client()?.register_agent(&agent, &key).await?
            }
            Identity::Group(group) => match group {
                Group::Create { group, key } => {
                    self.owner_client()?.create_group(&group, &key).await?
                }
                Group::CreateDelegated { group, grant, key } => {
                    if self.select.session.is_none() || self.select.confirm_owner.is_some() {
                        return Err(Error::InvalidInput(
                            "create-delegated requires --session without Owner confirmation",
                        )
                        .into());
                    }
                    let scope = self.bound(None).await?;
                    let receipt = scope
                        .client
                        .create_group_delegated(&group, &scope.agent, grant, &key)
                        .await?;
                    return Ok(emit(&receipt));
                }
                Group::Invite { group, user, key } => {
                    self.owner_client()?.invite(&group, &user, &key).await?
                }
                Group::Join {
                    group,
                    invitation,
                    key,
                } => {
                    let agent = self.take_target()?;
                    self.owner_client()?
                        .join(&group, &agent, invitation, &key)
                        .await?
                }
                Group::RemoveMember { group, user, key } => {
                    self.owner_client()?
                        .remove_member(&group, &user, &key)
                        .await?
                }
                Group::DisableAgent { group, agent, key } => {
                    self.owner_client()?
                        .disable_agent(&group, &agent, &key)
                        .await?
                }
            },
            Identity::Session(Session::Issue { group, key }) => {
                let agent = self.take_target()?;
                let (client, login, store) = self.owner()?;
                let receipt = client
                    .issue_session(&group, &agent, &login.device_id, &key)
                    .await?;
                if let OwnerReceipt::Issued(g) = &receipt {
                    store.issue(login.login_id, g)?;
                }
                receipt
            }
            Identity::Session(Session::Revoke { id, key }) => {
                let (client, login, store) = self.owner()?;
                let receipt = client.revoke_session(id, &key).await?;
                store.revoke(&login, id)?;
                receipt
            }
        };
        Ok(emit(&receipt))
    }
}
