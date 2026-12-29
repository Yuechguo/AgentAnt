//! Closed v1 routes. A payload is data, never a method, URL, credential or
//! assumed identity. Owner proof is attached only to an explicitly marked route.

use std::num::NonZeroU64;

use reqwest::{Method, RequestBuilder, StatusCode, header::IF_MATCH};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{Client, Error, Result, SessionInfo, valid_id, validate_segments};

mod receipt;
mod skill;
#[cfg(test)]
mod tests;
pub use skill::{SkillPackage, SkillPin};

#[derive(Clone, Copy)]
pub enum Resource<'a> {
    Tasks(Option<&'a str>),
    Task(&'a str),
    Consultation(&'a str, &'a str),
    Threads(Option<&'a str>),
    Thread(&'a str, Option<&'a str>),
    Receipts(&'a str),
    Processing(&'a str, Uuid, NonZeroU64),
    Contexts(&'a str, Option<&'a str>),
    Requests(&'a str, Option<&'a str>),
    Grants(&'a str, Option<&'a str>),
    Context(&'a str, NonZeroU64),
    ContextChanges(&'a str, u64),
    Sources,
    Manifest(&'a str, &'a str),
    Run(&'a str, &'a str),
    Asset(&'a str, &'a str, &'a str, Option<&'a str>),
    Audit,
    Memories(Option<&'a str>),
    Memory(&'a str),
    Reviews(Option<&'a str>),
    Candidate(&'a str, &'a str),
    AssetChanges(&'a str, &'a str, &'a str),
    Bindings(&'a str, Option<&'a str>),
    Experts,
    Policies,
    Questions(Option<&'a str>),
    Cases(&'a str),
    Model,
    Traces(Option<&'a str>),
    Trace(&'a str),
    Directory {
        capability: Option<&'a str>,
        kind: Option<&'a str>,
        role: Option<&'a str>,
        after: Option<&'a str>,
    },
    Service(&'a str),
    ServiceAccess(Option<&'a str>, Option<Uuid>),
    Workflows(Option<&'a str>),
    Workflow(&'a str),
    WorkflowEvents(&'a str, u64),
    Triggers,
}

#[derive(Clone, Copy)]
pub enum Change<'a> {
    Receipt(&'a str),
    Offset,
    Lease(&'a str),
    Process(&'a str),
    Stop,
    CreateTask,
    Handshake(&'a str),
    HandshakeAck(&'a str),
    Round(&'a str),
    Plan(&'a str),
    Agree(&'a str),
    CreateItem(&'a str),
    Release(&'a str, &'a str),
    Suspend(&'a str, &'a str),
    Reassign(&'a str, &'a str),
    ForceRelease(&'a str, &'a str),
    Result(&'a str),
    Review(&'a str, &'a str),
    Consult(&'a str),
    Opinion(&'a str, &'a str),
    Critique(&'a str, &'a str),
    Decide(&'a str, &'a str),
    Publish(Option<NonZeroU64>),
    RevokeContext(&'a str, NonZeroU64),
    RequestContext,
    CancelRequest(&'a str),
    Grant,
    RevokeGrant(&'a str),
    RegisterSource,
    Preview,
    Approve(&'a str),
    Sync(&'a str),
    Cancel(&'a str, &'a str),
    RevokeSource(&'a str),
    SaveMemory,
    EditMemory(&'a str, NonZeroU64),
    Forget(&'a str, NonZeroU64),
    Draft,
    ReviewAsset,
    Bind(&'a str),
    Policy,
    RevokePolicy(&'a str),
    Expose,
    Close(&'a str),
    AskExpert,
    Answer(&'a str),
    Triage,
    WithdrawTriage(&'a str),
    ConfigureModel,
    DeleteTrace(&'a str),
    PublishService,
    WithdrawService(&'a str),
    Heartbeat(&'a str),
    RequestServiceAccess(&'a str),
    DecideServiceAccess(&'a str),
    StartWorkflow,
    ControlWorkflow(&'a str),
    DraftWorkflow(&'a str),
    ApproveWorkflow(&'a str),
    CreateTrigger,
    StopTrigger(&'a str),
    TriggerEvent(&'a str),
}

struct Route<'a> {
    feature: &'static str,
    path: Vec<&'a str>,
    method: Method,
    owner: bool,
    query: Vec<(&'static str, String)>,
    revision: Option<NonZeroU64>,
}

impl<'a> Route<'a> {
    fn new(feature: &'static str, method: Method, path: Vec<&'a str>) -> Self {
        Self {
            feature,
            method,
            path,
            owner: false,
            query: vec![],
            revision: None,
        }
    }

    fn owner(mut self) -> Self {
        self.owner = true;
        self
    }

    fn param(mut self, field: &'static str, value: Option<&str>) -> Self {
        if let Some(value) = value {
            self.query.push((field, value.to_owned()));
        }
        self
    }

    fn matching(mut self, revision: Option<NonZeroU64>) -> Self {
        self.revision = revision;
        self
    }
}

impl<'a> Resource<'a> {
    fn route(self) -> Route<'a> {
        use Resource::*;
        let get = |feature, path| Route::new(feature, Method::GET, path);
        match self {
            Tasks(after) => get("tasks", vec!["tasks"])
                .param("mine", Some("true"))
                .param("after", after)
                .param("limit", Some("50")),
            Task(t) => get("tasks", vec!["tasks", t]),
            Consultation(t, id) => get("tasks", vec!["tasks", t, "consultations", id]),
            Threads(after) => get("conversation_history", vec!["threads"]).param("after", after),
            Thread(id, after) => {
                get("receipts", vec!["threads", id, "messages"]).param("after", after)
            }
            Receipts(id) => get("receipts", vec!["messages", id, "receipts"]),
            Processing(id, operation, epoch) => {
                get("receipts", vec!["deliveries", id, "processing"])
                    .param("operation_id", Some(&operation.to_string()))
                    .param("lease_epoch", Some(&epoch.to_string()))
            }
            Contexts(t, after) => get("contexts", vec!["contexts"])
                .param("task_id", Some(t))
                .param("after", after),
            Requests(t, after) => get("contexts", vec!["context-requests"])
                .param("task_id", Some(t))
                .param("after", after),
            Grants(t, after) => get("contexts", vec!["grants"])
                .param("task_id", Some(t))
                .param("after", after),
            Context(id, v) => {
                get("contexts", vec!["contexts", id]).param("version", Some(&v.to_string()))
            }
            ContextChanges(id, v) => get("contexts", vec!["contexts", id, "changes"])
                .param("after", Some(&v.to_string())),
            Sources => get("knowledge", vec!["sources"]),
            Manifest(id, p) => get("knowledge", vec!["sources", id, "previews", p]).owner(),
            Run(id, run) => get("knowledge", vec!["sources", id, "runs", run]).owner(),
            Asset(source, id, version, task) => {
                get("knowledge", vec!["assets", id, "versions", version])
                    .param("source_id", Some(source))
                    .param("task_id", task)
            }
            Audit => get("audit", vec!["audit"]).owner(),
            Memories(after) => get("library", vec!["me", "memories"])
                .param("after", after)
                .owner(),
            Memory(id) => get("library", vec!["me", "memories", id]).owner(),
            Reviews(after) => get("library", vec!["reviews"])
                .param("after", after)
                .owner(),
            Candidate(id, v) => get("library", vec!["reviews", id, "versions", v]).owner(),
            AssetChanges(id, v, from) => {
                get("library", vec!["assets", id, "versions", v, "changes"])
                    .param("from", Some(from))
            }
            Bindings(agent, t) => {
                get("library", vec!["agents", agent, "bindings"]).param("task_id", t)
            }
            Experts => get("experts", vec!["experts"]),
            Policies => get("experts", vec!["experts", "policies"]).owner(),
            Questions(after) => get("experts", vec!["experts", "questions"]).param("after", after),
            Cases(id) => get("experts", vec!["experts", "questions", id, "cases"]),
            Model => get("model_controls", vec!["models"]).owner(),
            Traces(after) => get("model_controls", vec!["models", "traces"])
                .param("after", after)
                .owner(),
            Trace(id) => get("model_controls", vec!["models", "traces", id]).owner(),
            Directory {
                capability,
                kind,
                role,
                after,
            } => get("registry", vec!["registry"])
                .param("capability", capability)
                .param("kind", kind)
                .param("role", role)
                .param("after", after),
            Service(id) => get("registry", vec!["registry", id]),
            ServiceAccess(status, after) => get("registry", vec!["registry", "access"])
                .param("status", status)
                .param("after", after.map(|id| id.to_string()).as_deref()),
            Workflows(after) => get("workflows", vec!["workflows"]).param("after", after),
            Workflow(id) => get("workflows", vec!["workflows", id]),
            WorkflowEvents(id, after) => get("workflows", vec!["workflows", id, "events"])
                .param("after", Some(&after.to_string())),
            Triggers => get("workflows", vec!["workflow-triggers"]),
        }
    }
}

impl<'a> Change<'a> {
    fn route(self) -> Route<'a> {
        use Change::*;
        let post = |feature, path| Route::new(feature, Method::POST, path);
        let delete = |feature, path| Route::new(feature, Method::DELETE, path).owner();
        match self {
            Receipt(id) => post("receipts", vec!["deliveries", id, "receipts"]),
            Offset => post("receipts", vec!["inbox", "offset"]),
            Lease(id) => post("receipts", vec!["deliveries", id, "lease"]),
            Process(id) => post("receipts", vec!["deliveries", id, "processing"]),
            Stop => post("receipts", vec!["inbox", "automation", "stop"]).owner(),
            CreateTask => post("tasks", vec!["tasks"]),
            Handshake(t) => post("tasks", vec!["tasks", t, "handshakes"]),
            HandshakeAck(t) => post("tasks", vec!["tasks", t, "handshake-acks"]),
            Round(t) => post("tasks", vec!["tasks", t, "rounds"]),
            Plan(t) => post("tasks", vec!["tasks", t, "plans"]),
            Agree(t) => post("tasks", vec!["tasks", t, "agreements"]).owner(),
            CreateItem(t) => post("tasks", vec!["tasks", t, "items"]),
            Release(t, i) => post("tasks", vec!["tasks", t, "items", i, "release"]),
            Suspend(t, i) => post("tasks", vec!["tasks", t, "items", i, "suspend"]).owner(),
            Reassign(t, i) => post("tasks", vec!["tasks", t, "items", i, "reassignment"]).owner(),
            ForceRelease(t, i) => {
                post("tasks", vec!["tasks", t, "items", i, "force-release"]).owner()
            }
            Result(t) => post("tasks", vec!["tasks", t, "results"]),
            Review(t, r) => post("tasks", vec!["tasks", t, "results", r, "reviews"]).owner(),
            Consult(t) => post("tasks", vec!["tasks", t, "consultations"]),
            Opinion(t, id) => post("tasks", vec!["tasks", t, "consultations", id, "opinions"]),
            Critique(t, id) => post("tasks", vec!["tasks", t, "consultations", id, "critiques"]),
            Decide(t, id) => {
                post("tasks", vec!["tasks", t, "consultations", id, "decision"]).owner()
            }
            Publish(previous) => post("contexts", vec!["contexts"]).matching(previous),
            RevokeContext(id, v) => {
                Route::new("contexts", Method::DELETE, vec!["contexts", id]).matching(Some(v))
            }
            RequestContext => post("contexts", vec!["context-requests"]),
            CancelRequest(id) => {
                Route::new("contexts", Method::DELETE, vec!["context-requests", id])
            }
            Grant => post("contexts", vec!["grants"]).owner(),
            RevokeGrant(id) => Route::new("contexts", Method::DELETE, vec!["grants", id]),
            RegisterSource => post("knowledge", vec!["sources"]).owner(),
            Preview => post("knowledge", vec!["sources", "preview"]).owner(),
            Approve(id) => post("knowledge", vec!["sources", id, "approvals"]).owner(),
            Sync(id) => post("knowledge", vec!["sources", id, "sync"]).owner(),
            Cancel(id, run) => {
                post("knowledge", vec!["sources", id, "runs", run, "cancel"]).owner()
            }
            RevokeSource(id) => delete("knowledge", vec!["sources", id]),
            SaveMemory => post("library", vec!["me", "memories"]).owner(),
            EditMemory(id, v) => Route::new("library", Method::PATCH, vec!["me", "memories", id])
                .owner()
                .matching(Some(v)),
            Forget(id, v) => delete("library", vec!["me", "memories", id]).matching(Some(v)),
            Draft => post("library", vec!["assets", "drafts"]).owner(),
            ReviewAsset => post("library", vec!["reviews"]).owner(),
            Bind(agent) => {
                Route::new("library", Method::PUT, vec!["agents", agent, "bindings"]).owner()
            }
            Policy => post("experts", vec!["experts", "policies"]).owner(),
            RevokePolicy(id) => delete("experts", vec!["experts", "policies", id]),
            Expose => post("experts", vec!["experts", "exposure"]).owner(),
            Close(id) => delete("experts", vec!["experts", "exposure", id]),
            AskExpert => post("experts", vec!["experts", "questions"]),
            Answer(id) => post("experts", vec!["experts", "questions", id, "answer"]).owner(),
            Triage => post("experts", vec!["triage", "releases"]).owner(),
            WithdrawTriage(id) => delete("experts", vec!["triage", "releases", id]),
            ConfigureModel => post("model_controls", vec!["models"]).owner(),
            DeleteTrace(id) => delete("model_controls", vec!["models", "traces", id]),
            PublishService => post("registry", vec!["registry"]).owner(),
            WithdrawService(id) => delete("registry", vec!["registry", id]),
            Heartbeat(id) => post("registry", vec!["registry", id, "heartbeat"]),
            RequestServiceAccess(id) => post("registry", vec!["registry", id, "access"]),
            DecideServiceAccess(id) => post("registry", vec!["registry", "access", id]).owner(),
            StartWorkflow => post("workflows", vec!["workflows"]),
            ControlWorkflow(id) => post("workflows", vec!["workflows", id, "control"]),
            DraftWorkflow(id) => post("workflows", vec!["workflows", id, "draft"]),
            ApproveWorkflow(id) => post("workflows", vec!["workflows", id, "approve"]).owner(),
            CreateTrigger => post("workflows", vec!["workflow-triggers"]).owner(),
            StopTrigger(id) => delete("workflows", vec!["workflow-triggers", id]),
            TriggerEvent(id) => post("workflows", vec!["workflow-triggers", id, "events"]),
        }
    }
}

pub(crate) fn has_secret(value: &Value) -> bool {
    match value {
        Value::Object(fields) => fields.iter().any(|(key, v)| {
            matches!(
                key.to_ascii_lowercase().as_str(),
                "authorization"
                    | "x-owner-authorization"
                    | "token"
                    | "bearer"
                    | "secret"
                    | "password"
                    | "api_key"
                    | "api-key"
                    | "credential"
                    | "credentials"
                    | "group_key"
                    | "private_key"
                    | "signature-input"
                    | "access_token"
                    | "refresh_token"
                    | "owner_token"
                    | "session_token"
                    | "proof"
                    | "login_proof"
                    | "owner_authorization"
                    | "idempotency_key"
                    | "headers"
                    | "endpoint"
                    | "url"
            ) || has_secret(v)
        }),
        Value::Array(items) => items.iter().any(has_secret),
        _ => false,
    }
}

fn check_input(value: &Value) -> Result<()> {
    if !value.is_object()
        || has_secret(value)
        || [
            "owner_id",
            "agent_id",
            "workspace_id",
            "group_id",
            "user_id",
            "from_agent_id",
            "from",
            "session_id",
            "membership_epoch",
            "device_id",
            "actor",
            "actor_id",
            "command",
            "argv",
            "method",
            "path",
        ]
        .iter()
        .any(|k| value.get(*k).is_some())
    {
        return Err(Error::InvalidInput(
            "expected an operation body without identity or credentials",
        ));
    }
    Ok(())
}

impl Client {
    // Never make an Owner-bearing Client public or reuse it across requests.
    pub(crate) fn scoped(&self, needs_owner: bool, owner: Option<&Client>) -> Result<Self> {
        match (needs_owner, owner) {
            (false, None) => Ok(self.clone()),
            (false, Some(_)) => Err(Error::InvalidInput(
                "unexpected Owner proof for this operation",
            )),
            (true, Some(login))
                if self.temporary.is_none()
                    && login.origin == self.origin
                    && login.bearer != self.bearer =>
            {
                let proof = login.bearer.clone().ok_or(Error::OwnerRequired)?;
                Ok(Self {
                    owner_proof: Some(proof),
                    ..self.clone()
                })
            }
            (true, _) => Err(Error::OwnerRequired),
        }
    }

    async fn prepare(
        &self,
        group: &str,
        route: Route<'_>,
        key: Option<&str>,
        owner: Option<&Client>,
    ) -> Result<(Self, RequestBuilder)> {
        validate_segments(&[group])?;
        let scoped = self.scoped(route.owner, owner)?;
        let mut path = if route.path.first() == Some(&"me") {
            Vec::new()
        } else {
            vec!["groups", group]
        };
        path.extend(route.path);
        let mut req = match key {
            Some(k) => scoped.keyed(route.method, &path, k)?,
            None => scoped.request(route.method, &path)?,
        };
        for (field, value) in route.query {
            validate_segments(&[&value])?;
            req = req.query(&[(field, value)]);
        }
        if let Some(v) = route.revision {
            req = req.header(IF_MATCH, format!("\"{v}\""));
        }
        self.capabilities().await?.require(route.feature)?;
        Ok((scoped, req))
    }

    pub async fn session_info(&self) -> Result<SessionInfo> {
        let req = self.request(Method::GET, &["me", "session"])?;
        self.json(req, StatusCode::OK).await
    }

    async fn read_object(&self, req: RequestBuilder) -> Result<Value> {
        let value: Value = self.json(req, StatusCode::OK).await?;
        if !value.is_object() || has_secret(&value) {
            return Err(Error::Protocol);
        }
        Ok(value)
    }

    pub async fn read(
        &self,
        group: &str,
        resource: Resource<'_>,
        owner: Option<&Client>,
    ) -> Result<Value> {
        let (client, req) = self.prepare(group, resource.route(), None, owner).await?;
        let value = client.read_object(req).await?;
        let valid = match resource {
            Resource::Task(t) => value["task_id"] == t,
            Resource::Threads(_) => value["group_id"] == group && value["threads"].is_array(),
            Resource::Thread(id, _) => value["thread_id"] == id && value["messages"].is_array(),
            Resource::Receipts(id) => value["message_id"] == id && value["receipts"].is_array(),
            Resource::Manifest(_, id) => value["preview_id"] == id,
            Resource::Run(_, id) => value["run_id"] == id,
            Resource::Candidate(id, v) => value["asset_id"] == id && value["version"] == v,
            Resource::Memory(id) => value["id"] == id,
            Resource::Context(id, version) => {
                value["context_id"] == id
                    && value["version"] == version.get()
                    && value["group_id"] == group
            }
            Resource::Asset(source, id, version, _) => {
                value["source_id"] == source
                    && value["asset_id"] == id
                    && value["version"] == version
            }
            Resource::Directory { .. } => value["services"].is_array(),
            Resource::Service(id) => value["service_id"] == id,
            Resource::ServiceAccess(..) => value["requests"].is_array(),
            Resource::Workflows(_) => value["runs"].is_array(),
            Resource::Workflow(id) => {
                value["run_id"] == id
                    && value["steps"].is_array()
                    && value["revision"].is_u64()
                    && value["events"].is_array()
            }
            Resource::WorkflowEvents(id, _) => {
                value["run_id"] == id && value["events"].is_array() && value["next"].is_u64()
            }
            Resource::Triggers => value["triggers"].is_array(),
            _ => true,
        };
        valid.then_some(value).ok_or(Error::Protocol)
    }

    pub async fn change(
        &self,
        group: &str,
        action: Change<'_>,
        key: &str,
        body: Option<&Value>,
        owner: Option<&Client>,
    ) -> Result<Value> {
        let route = action.route();
        if (route.method == Method::DELETE) != body.is_none() {
            return Err(Error::InvalidInput(
                "invalid request body for this operation",
            ));
        }
        if let Some(value) = body {
            check_input(value)?;
            if matches!(action, Change::Agree(_))
                && (value["decision"] != "AGREE"
                    || !value["topic_id"].as_str().is_some_and(valid_id)
                    || !value["plan_rev"].as_str().is_some_and(valid_id)
                    || !value["digest"]
                        .as_str()
                        .is_some_and(|d| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit())))
            {
                return Err(Error::InvalidInput(
                    "provide the reviewed topic, revision, digest and explicit AGREE decision",
                ));
            }
        }
        let (client, mut req) = self.prepare(group, route, Some(key), owner).await?;
        if let Some(value) = body {
            if client.reflects_credential(value) {
                return Err(Error::InvalidInput(
                    "unexpected credential in operation body",
                ));
            }
            req = req.json(value);
        }
        client
            .write(req, StatusCode::OK, |r| action.accepts(body, r))
            .await
    }

    pub async fn start_workflow(&self, group: &str, key: &str, spec: &Value) -> Result<Value> {
        self.change(group, Change::StartWorkflow, key, Some(spec), None)
            .await
    }

    pub async fn workflow_run(&self, group: &str, run: Uuid) -> Result<Value> {
        self.read(group, Resource::Workflow(&run.to_string()), None)
            .await
    }

    pub async fn draft_workflow(
        &self,
        group: &str,
        run: Uuid,
        key: &str,
        draft: &Value,
    ) -> Result<Value> {
        self.change(
            group,
            Change::DraftWorkflow(&run.to_string()),
            key,
            Some(draft),
            None,
        )
        .await
    }

    pub async fn tasks(&self, group: &str) -> Result<Vec<Value>> {
        let mut tasks = Vec::new();
        let mut after: Option<String> = None;
        // A short first page is not proof of a unique task. Refuse to
        // auto-select from a truncated, duplicate or malformed listing.
        for _ in 0..100 {
            let mut value = self
                .read(group, Resource::Tasks(after.as_deref()), None)
                .await?;
            let page = value["tasks"].as_array_mut().ok_or(Error::Protocol)?;
            if page.len() > 50
                || page
                    .iter()
                    .any(|t| !t["task_id"].as_str().is_some_and(valid_id))
            {
                return Err(Error::Protocol);
            }
            tasks.append(page);
            match value.get("next_cursor") {
                Some(Value::Null) => {
                    tasks.sort_by(|a, b| a["task_id"].as_str().cmp(&b["task_id"].as_str()));
                    if tasks
                        .windows(2)
                        .any(|pair| pair[0]["task_id"] == pair[1]["task_id"])
                    {
                        return Err(Error::Protocol);
                    }
                    return Ok(tasks);
                }
                Some(Value::String(cursor))
                    if valid_id(cursor)
                        && tasks
                            .last()
                            .is_some_and(|t| t["task_id"] == cursor.as_str())
                        && after.as_ref().is_none_or(|a| a < cursor) =>
                {
                    after = Some(cursor.clone());
                }
                _ => return Err(Error::Protocol),
            }
        }
        Err(Error::Protocol)
    }

    async fn query(&self, group: &str, route: Route<'_>, body: &Value) -> Result<Value> {
        // These POSTs read a snapshot and never create a replayable business receipt.
        let key = Uuid::new_v4().to_string();
        let (client, req) = self.prepare(group, route, Some(&key), None).await?;
        client.read_object(req.json(body)).await
    }

    pub async fn bootstrap(&self, group: &str, task: &str) -> Result<Value> {
        validate_segments(&[task])?;
        let route = Route::new("bootstrap", Method::POST, vec!["context", "bootstrap"]);
        let v = self.query(group, route, &json!({"task_id":task})).await?;
        if v["task_id"] != task
            || v["task"]["task_id"] != task
            || !v["policy_rev"].is_u64()
            || !v["cards"].is_array()
            || !v["skills"].is_array()
            || !v["unread"].is_u64()
            || !v["pending"].is_u64()
            || !v["knowledge_available"].is_boolean()
            || !v["view_id"]
                .as_str()
                .is_some_and(|s| Uuid::parse_str(s).is_ok())
            || !v.get("event_cursor").is_some_and(|c| {
                c.is_null() || c.as_str().is_some_and(|s| Uuid::parse_str(s).is_ok())
            })
        {
            return Err(Error::Protocol);
        }
        Ok(v)
    }

    pub async fn search(
        &self,
        group: &str,
        text: &str,
        source: Option<&str>,
        task: Option<&str>,
        limit: Option<u16>,
    ) -> Result<Value> {
        if text.trim().is_empty()
            || text.contains('\0')
            || text.len() > 256
            || self.token().is_some_and(|s| text.contains(s))
            || limit.is_some_and(|n| !(1..=50).contains(&n))
        {
            return Err(Error::InvalidInput("invalid search text or limit"));
        }
        let mut body = json!({"query":text});
        for (name, value) in [("source_id", source), ("task_id", task)] {
            if let Some(id) = value {
                validate_segments(&[id])?;
                body[name] = json!(id);
            }
        }
        if let Some(n) = limit {
            body["limit"] = json!(n);
        }
        let route = Route::new("knowledge", Method::POST, vec!["knowledge", "search"]);
        let v = self.query(group, route, &body).await?;
        if !v["degraded"].is_boolean()
            || !v["hits"].as_array().is_some_and(|hits| {
                hits.iter().all(|h| {
                    ["source_id", "asset_id", "version"]
                        .iter()
                        .all(|k| h[*k].as_str().is_some_and(valid_id))
                        && source.is_none_or(|s| h["source_id"] == s)
                })
            })
        {
            return Err(Error::Protocol);
        }
        Ok(v)
    }

    /// A canonical target is hashed as data, never interpreted as a URL.
    pub async fn resolve_action(
        &self,
        group: &str,
        action: &str,
        target: &str,
        key: &str,
    ) -> Result<bool> {
        validate_segments(&[group, action])?;
        if target.len() > 1024 || !target.split('/').all(valid_id) {
            return Err(Error::InvalidInput(
                "expected the original canonical target",
            ));
        }
        if let Some(me) = self.temporary() {
            let mail = match action {
                "inbox_offset" => target == "inbox/offset",
                "delivery_receipt" => target
                    .strip_prefix("deliveries/")
                    .and_then(|s| s.strip_suffix("/receipts"))
                    .is_some_and(|id| Uuid::parse_str(id).is_ok_and(|u| u.to_string() == id)),
                _ => false,
            };
            if group != me.group_id || !mail {
                return Err(Error::Authentication);
            }
        }
        let body =
            json!({"operation":"action", "group_id":group, "action":action, "target":target});
        let req = self.post(&["operations", "resolve"], key, &body)?;
        match self.read_object(req).await?["status"].as_str() {
            Some("committed") => Ok(true),
            Some("unknown") => Ok(false),
            _ => Err(Error::Protocol),
        }
    }
}
