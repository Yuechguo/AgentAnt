"""Check architecture, wire examples and migration pairs without a running service."""

import argparse
from collections import Counter
from functools import cache
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess
import sys
import tomllib
from urllib.parse import urlsplit

from jsonschema import Draft202012Validator, FormatChecker
import yaml


ROOT = Path(__file__).resolve().parents[2]
CONTRACTS = ROOT / "contracts"
SAMPLES = {
    "capabilities": "Capabilities", "send": "SendMessage", "accepted": "Accepted",
    "send_group": "SendMessage", "send_task": "SendMessage", "send_task_private": "SendMessage",
    "send_thread": "SendMessage", "inbox": "Inbox", "inbox_task": "Inbox",
    "event": "Event", "error": "Error", "claim": "Claim", "claimed": "Claimed",
    "login": "Login", "logged_in": "LoggedIn", "login_replay": "LoginReceipt", "logged_out": "LoggedOut",
    "my_agents": "MyAgents", "owner_groups": "OwnerGroups", "session_groups": "SessionGroups",
    "my_invitations": "MyInvitations", "register_agent": "RegisterAgent", "registered": "Registered",
    "create_group": "CreateGroup", "created": "Created", "invite": "Invite", "invited": "Invited",
    "join": "Join", "joined": "Joined", "issue_session": "IssueSession", "issued": "Issued",
    "session_replay": "SessionReceipt", "revoked": "Revoked", "removed": "Removed", "disabled": "Disabled",
    "owner_operation": "OwnerOperation", "owner_resolution": "Resolution", "unknown": "Resolution",
    "unauthenticated": "Error", "forbidden": "Error",
}

# operationId -> method, relative path, non-secret response example.
OWNER_ACTIONS = {
    "register_agent": ("post", "/agents", "registered"),
    "create_group": ("post", "/groups", "created"),
    "invite": ("post", "/groups/{g}/invitations", "invited"),
    "join": ("post", "/groups/{g}/join", "joined"),
    "issue_session": ("post", "/sessions", "session_replay"),
    "revoke_session": ("delete", "/sessions/{id}", "revoked"),
    "remove_member": ("delete", "/groups/{g}/members/{user}", "removed"),
    "disable_agent": ("delete", "/groups/{g}/agents/{agent}", "disabled"),
}
IDENTITY = {
    **OWNER_ACTIONS,
    "login": ("post", "/logins", "login_replay"),
    "logout": ("delete", "/logins/{id}", "logged_out"),
    "my_agents": ("get", "/me/agents", "my_agents"),
    "my_invitations": ("get", "/me/invitations", "my_invitations"),
}

# The base owns these routes. A fragment must not replace, rename or add
# a verb to a legacy path, even by using different template variable names.
LEGACY = {
    "healthz": ("get", "/healthz"), "readyz": ("get", "/readyz"),
    "capabilities": ("get", "/ant/v1/capabilities"), "groups": ("get", "/ant/v1/me/groups"),
    "members": ("get", "/ant/v1/groups/{g}/members"), "events": ("get", "/ant/v1/events"),
    "send_message": ("post", "/ant/v1/groups/{g}/messages"), "inbox": ("get", "/ant/v1/groups/{g}/inbox"),
    "claim_item": ("post", "/ant/v1/groups/{g}/tasks/{t}/items/{id}/claim"),
    "resolve": ("post", "/ant/v1/operations/resolve"),
    **{name: (method, "/ant/v1" + route) for name, (method, route, _) in IDENTITY.items()},
}
LEGACY_PUBLIC = {LEGACY[name] for name in ("healthz", "readyz", "capabilities")}

# Only intranet.yaml can supply these exact method/path pairs. Public access
# is never inferred from a prefix, an operation name or an omitted scheme.
INTRANET = {
    ("get", "/ant/v1/access/config"): ("access_config", "public", "200"),
    ("post", "/ant/v1/access/register"): ("access_register", "public", "201"),
    ("post", "/ant/v1/access/login"): ("access_login", "public", "201"),
    ("post", "/ant/v1/access/devices"): ("access_devices", "public", "201"),
    ("post", "/ant/v1/access/poll"): ("access_poll", "public", "200"),
    ("post", "/ant/v1/access/review"): ("access_review", "ownerBearer", "200"),
    ("post", "/ant/v1/access/decide"): ("access_decide", "ownerBearer", "201"),
    ("post", "/ant/v1/access/disconnect"): ("access_disconnect", "syntheticBearer", "200"),
    ("get", "/ant/v1/me/devices"): ("my_devices", "ownerBearer", "200"),
    ("post", "/ant/v1/me/listeners"): ("allow_listener", "ownerBearer", "201"),
    ("delete", "/ant/v1/me/listeners/{id}"): ("stop_listener", "ownerBearer", "200"),
    ("get", "/ant/v1/me/listener"): ("listener_policy", "syntheticBearer", "200"),
    ("get", "/ant/v1/me/team/{g}"): ("team", "ownerBearer", "200"),
    ("post", "/ant/v1/me/team/{g}/apply"): ("team_apply", "ownerBearer", "201"),
    ("post", "/ant/v1/me/team/{g}/review"): ("team_review", "ownerBearer", "201"),
    ("post", "/ant/v1/me/team/{g}/leave"): ("team_leave", "ownerBearer", "201"),
    ("get", "/ant/v1/me/group-grants"): ("my_group_grants", "ownerBearer", "200"),
    ("post", "/ant/v1/me/group-grants"): ("issue_group_grant", "ownerBearer", "201"),
    ("delete", "/ant/v1/me/group-grants/{id}"): ("revoke_group_grant", "ownerBearer", "200"),
    ("post", "/ant/v1/me/group-creations"): ("redeem_group_grant", "syntheticBearer", "201"),
}
INTRANET_PUBLIC = {route for route, (_, scope, _) in INTRANET.items() if scope == "public"}
INTRANET_PATHS = {path for _, path in INTRANET}
FEATURES = [
    "direct_messages", "inbox", "claim", "resolve", "events", "identity",
    "group_messages", "task_messages", "message_threads", "conversation_history",
    "receipts", "tasks", "knowledge", "contexts", "bootstrap", "library",
    "experts", "model_controls", "pinned_references", "audit", "registry", "workflows",
]
# Do not export a partial API that still advertises all the capabilities.
REQUIRED_PARTS = {"contexts", "experts", "intranet", "knowledge", "library", "models", "receipts", "tasks",
                  "registry", "workflows"}
MIGRATIONS = (
    "0001_collaboration", "0002_identity", "0003_jobs", "0004_mail", "0005_flow", "0006_knowledge",
    "0007_tasks", "0008_receipts", "0009_contexts", "0010_experts", "0011_library", "0012_models",
    "0013_references", "0014_limits", "0015_follow", "0016_answer_evidence",
    "0017_notifications", "0018_registry", "0019_workflows", "0020_federation",
    "0021_team_portal", "0022_intranet", "0023_listener_login",
)

# Production edges only. A new workspace member requires an explicit decision
# about which side of the application/adapter boundary it belongs on.
EDGES = {
    "ant-mail": set(), "ant-tasks": set(), "ant-ports": set(), "ant-client": {"ant-ports"},
    "ant-application": {"ant-mail", "ant-tasks", "ant-ports"},
    "ant-postgres": {"ant-application", "ant-tasks", "ant-ports", "ant-memory"},
    "ant-knowledge": {"ant-ports"}, "ant-memory": {"ant-ports"},
    "ant-cli": {"ant-client"}, "ant-worker": {"ant-postgres"},
    "ant-proxy": {"ant-application", "ant-postgres", "ant-ports"},
    "ant-collector": {"ant-knowledge", "ant-ports"},
}
CORE = {"ant-mail", "ant-tasks", "ant-ports", "ant-application"}


def require(condition, why):
    if not condition:
        raise ValueError(why)


def check_dependencies():
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked"], cwd=ROOT,
    ))
    packages = {pkg["name"]: pkg for pkg in metadata["packages"]}
    require(packages.keys() == EDGES.keys(), "Update the workspace dependency policy")
    for name, pkg in packages.items():
        for dep in pkg["dependencies"]:
            if dep["kind"] == "dev":
                continue
            target = dep["name"]
            edge = f"{name} -> {target}"
            if "path" in dep or target in packages:
                require(target in EDGES[name], f"Disallowed workspace dependency: {edge}")
                require(Path(dep["path"]).resolve() == Path(packages[target]["manifest_path"]).parent,
                        f"Not the workspace package: {edge}")
            elif name in CORE:
                require(target in {"async-trait", "serde", "serde_json", "sha2", "thiserror", "uuid"},
                        f"Core dependency needs review: {edge}")
            elif target in {"sqlx", "tokio-postgres", "diesel"}:
                require(name == "ant-postgres", f"Storage outside adapter: {edge}")
            elif target in {"reqwest", "hyper", "ureq", "async-openai"}:
                require(name == "ant-client" or (target == "reqwest" and name in {"ant-collector", "ant-proxy"}),
                        f"Unapproved outbound transport: {edge}")
    print(f"Cargo: {len(packages)} packages, dependency boundaries OK")


def sample(name):
    return json.loads((CONTRACTS / "examples" / f"{name}.json").read_text(encoding="utf-8"))


def d03():
    """Frozen synthetic exchange, not a historical executable or a second live service."""
    return json.loads(Path(__file__).with_name("d03.json").read_text(encoding="utf-8"))


class ContractLoader(getattr(yaml, "CSafeLoader", yaml.SafeLoader)):
    """Do not let YAML's last-key-wins behavior hide routes or schema constraints."""

    def construct_mapping(self, node, deep=False):
        result = {}
        for key_node, value_node in node.value:
            key = self.construct_object(key_node, deep=deep)
            where = f"{key_node.start_mark.name}:{key_node.start_mark.line + 1}"
            require(isinstance(key, str), f"Quote non-string key {key!r} at {where}")
            require(key not in result, f"Duplicate key {key!r} at {where}")
            result[key] = self.construct_object(value_node, deep=deep)
        return result


def load_yaml(path):
    with path.open(encoding="utf-8") as source:
        doc = yaml.load(source, Loader=ContractLoader)
    require(isinstance(doc, dict), f"Expected a mapping: {path}")
    return doc


def add_part(doc, part, filename):
    """Allow additive paths and components only, never defaults, servers or security schemes."""
    require(part.keys() <= {"paths", "components"} and isinstance(part.get("paths"), dict) and part["paths"],
            f"Expected paths and optional components in {filename}")
    components = part.get("components", {})
    require(isinstance(components, dict) and components.keys() <= {"schemas", "parameters", "responses"},
            f"Unexpected component section in {filename}")
    for path, methods in part["paths"].items():
        require(isinstance(methods, dict) and methods and all(isinstance(op, dict) for op in methods.values()),
                f"Expected operations in {filename}: {path}")
        if filename != "intranet.yaml":
            require(path not in INTRANET_PATHS and (path.startswith(("/ant/v1/groups/{g}/", "/ant/v1/me/"))
                    or path == "/ant/v1/groups/{g}"), f"Not a collaboration route in {filename}: {path}")
            for op in methods.values():
                security = op.get("security", doc.get("security"))
                require(security and all(security) and "x-intranet-only" not in op,
                        f"Unexpected access policy in {filename}: {path}")
    if filename == "intranet.yaml":
        routes = {(verb, path): op.get("operationId")
                  for path, methods in part["paths"].items() for verb, op in methods.items()}
        require(routes == {route: name for route, (name, _, _) in INTRANET.items()},
                "Missing or unexpected intranet operation")
    for group, incoming in (("paths", part["paths"]), *components.items()):
        dest = doc["paths"] if group == "paths" else doc["components"][group]
        require(isinstance(incoming, dict), f"Expected {group} mapping in {filename}")
        conflicts = dest.keys() & incoming.keys()
        require(not conflicts, f"Duplicate {group} in {filename}: {sorted(conflicts)}")
        dest.update(incoming)


@cache
def spec(name):
    """One validated, read-only document per protocol per runner. Copy before mutating."""
    require(name in {"ant", "ingest", "model"}, f"Unknown contract: {name}")
    doc = load_yaml(CONTRACTS / f"{name}.openapi.yaml")
    if name == "ant":
        base = {op["operationId"]: (verb, path)
                for path, methods in doc["paths"].items() for verb, op in methods.items()}
        require(base == LEGACY, "Legacy operation missing, changed or added outside contracts/parts")
        parts = sorted((CONTRACTS / "parts").glob("*.yaml"))
        missing = REQUIRED_PARTS - {p.stem for p in parts}
        require(not missing, f"Missing collaboration fragments: {sorted(missing)}")
        for path in parts:
            add_part(doc, load_yaml(path), path.name)
    # Resolve after merging: a part may use base or cross-part components.
    ops = check_document(doc)
    if name == "ant":
        check_public(doc, ops)
    elif name == "ingest":
        check_ingest(doc, ops)
    else:
        check_model(doc, ops)
    return doc


def ref(doc, pointer):
    require(isinstance(pointer, str) and re.fullmatch(r"#/components/[\w-]+/[\w.-]+", pointer),
            f"Expected a local component reference: {pointer}")
    _, _, group, name = pointer.split("/")
    require(name in doc["components"].get(group, {}), f"Unresolved reference: {pointer}")
    return doc["components"][group][name]


def check_refs(doc, node, in_schema=False):
    if isinstance(node, dict):
        require(not (node.keys() & {"$id", "$dynamicRef", "$recursiveRef"}), "Only local components are supported")
        if "$ref" in node:
            ref(doc, node["$ref"])
            if in_schema:
                require(node["$ref"].startswith("#/components/schemas/"), f"Not a schema: {node['$ref']}")
        if "schema" in node:
            Draft202012Validator.check_schema(node["schema"])
        for key, child in node.items():
            check_refs(doc, child, in_schema or key in {"schemas", "schema", "x-event-schema"})
    elif isinstance(node, list):
        for child in node:
            check_refs(doc, child, in_schema)


FORMATS = FormatChecker()


@FORMATS.checks("intranet-password", raises=UnicodeEncodeError)
def intranet_password(value):
    # JSON Schema minLength/maxLength count Unicode code points, not UTF-8 bytes.
    return not isinstance(value, str) or 12 <= len(value.encode("utf-8")) <= 128


def validator(doc, schema):
    return Draft202012Validator({"components": doc["components"], **schema}, format_checker=FORMATS)


def component(doc, name):
    return validator(doc, {"$ref": f"#/components/schemas/{name}"})


def json_wire(doc, message):
    return validator(doc, message["content"]["application/json"]["schema"])


def parameters(doc, op):
    return [ref(doc, p["$ref"]) if "$ref" in p else p for p in op.get("parameters", [])]


def closed_request(doc, schema):
    if "$ref" in schema:
        schema = ref(doc, schema["$ref"])
    if schema.get("additionalProperties") is False or schema.get("unevaluatedProperties") is False:
        return True
    return "oneOf" in schema and all(closed_request(doc, branch) for branch in schema["oneOf"])


def check_document(doc):
    require(doc["openapi"] == "3.1.0" and doc["info"]["version"], "OpenAPI version missing")
    json.dumps(doc, allow_nan=False)  # Reject recursive aliases and non-JSON YAML data.
    check_refs(doc, doc)
    for group, entries in doc["components"].items():
        require(all(re.fullmatch(r"[\w.-]+", key) for key in entries), f"Invalid {group} component name")
    for schema in doc["components"]["schemas"].values():
        Draft202012Validator.check_schema(schema)
    ops = {}
    templates = set()
    for path, methods in doc["paths"].items():
        require(methods and re.fullmatch(r"(?:/(?:[\w.-]+|\{\w+\}))+", path)
                and not {".", ".."}.intersection(path.split("/")), f"Invalid path: {path}")
        template = re.sub(r"\{\w+\}", "{}", path)
        require(template not in templates, f"Equivalent route already exists: {path}")
        templates.add(template)
        for method, op in methods.items():
            require(method in {"get", "post", "delete", "put", "patch"}, f"Invalid method at {path}: {method}")
            key = op["operationId"]
            require(re.fullmatch(r"[a-z][a-z0-9_]*", key) and "servers" not in op, f"Invalid operation: {key}")
            require(key not in ops, f"Repeated operation: {key}")
            ops[key] = (method, path)
            params = parameters(doc, op)
            seen = set()
            for p in params:
                place, name = p["in"], p["name"]
                identity = (place, name.lower() if place == "header" else name)
                require(place in {"query", "header", "path"} and name and p.get("schema"),
                        f"Invalid parameter: {key}.{name}")
                require(identity not in seen, f"Duplicate parameter: {key}.{name}")
                seen.add(identity)
                if place == "path":
                    require(p.get("required") is True, f"Optional path parameter: {key}.{name}")
            variables = [p["name"] for p in params if p["in"] == "path"]
            require(sorted(re.findall(r"\{(\w+)\}", path)) == sorted(variables), f"Path parameters: {key}")
            responses = op["responses"]
            require(all(re.fullmatch(r"[1-5]\d\d|default", code) for code in responses),
                    f"Invalid response status: {key}")
            require(any(code.startswith("2") for code in responses), f"No success response: {key}")
            route = (method, path)
            if route in LEGACY_PUBLIC or route in INTRANET_PUBLIC:
                require(op.get("security") == [], f"Expected explicit public access: {key}")
            else:
                security = op.get("security", doc.get("security"))
                require(security and all(security), f"No authentication: {key}")
            if route not in LEGACY_PUBLIC:
                require(responses.get("default") == {"$ref": "#/components/responses/Error"},
                        f"Missing safe default error: {key}")
            if method != "get":
                require(any(p["name"] == "Idempotency-Key" and p["in"] == "header" and p.get("required") is True
                            for p in params), f"Missing idempotency key: {key}")
            if "requestBody" in op:
                body = op["requestBody"]
                require(method != "get" and body.get("required") is True, f"Unexpected or optional body: {key}")
                require(body["content"]["application/json"]["schema"], f"Missing JSON request schema: {key}")
    return ops


def check_public(doc, ops):
    require(LEGACY.items() <= ops.items(), "Missing or changed legacy operation")
    if INTRANET_PATHS & doc["paths"].keys():
        require(all(ops.get(name) == route for route, (name, _, _) in INTRANET.items()),
                "Incomplete intranet operation inventory")
    discovery = json_wire(doc, doc["paths"]["/ant/v1/capabilities"]["get"]["responses"]["200"])
    require(discovery.is_valid(sample("capabilities")) and sample("capabilities")["features"] == FEATURES
            and doc["components"]["schemas"]["Capabilities"]["properties"]["features"]["examples"] == [FEATURES],
            "Unexpected public features")
    for scheme in ("syntheticProof", "ownerBearer", "syntheticBearer", "runtimeBearer"):
        auth = doc["components"]["securitySchemes"][scheme]
        require(auth["type"] == "http" and auth["scheme"] == "bearer", f"Wrong authentication: {scheme}")

    for name, (method, path) in ops.items():
        op = doc["paths"][path][method]
        route = (method, path)
        created = name in LEGACY and method == "post" and name not in {"resolve", "claim_item"}
        success = "201" if created else "200"
        if path in INTRANET_PATHS or path.startswith("/ant/v1/access/"):
            require(route in INTRANET and INTRANET[route][0] == name, f"Unexpected intranet route: {name}")
            _, scope, success = INTRANET[route]
            security = [] if route in INTRANET_PUBLIC else [{scope: []}]
            require("security" in op and op.get("x-intranet-only", False) is (name != "access_config"),
                    f"Missing or wrong intranet boundary: {name}")
            require(("requestBody" in op) == (method == "post"), f"Wrong intranet body: {name}")
            if name in {"access_register", "access_login"}:
                require("409" in op["responses"], f"Missing replay conflict: {name}")
        elif route in LEGACY_PUBLIC:
            security = []
        elif name == "login":
            security = [{"syntheticProof": []}]
        elif name in IDENTITY:
            security = [{"ownerBearer": []}]
        elif name in {"groups", "resolve"}:
            security = [{"ownerBearer": []}, {"syntheticBearer": []}]
        elif name in {"runtime_heartbeat", "runtime_queue", "runtime_request", "runtime_action"}:
            require(path.startswith("/ant/v1/groups/{g}/runtime/{service}/"), "Workload credential scope")
            security = [{"syntheticBearer": []}, {"runtimeBearer": []}]
        else:
            security = [{"syntheticBearer": []}]
        require(op.get("security", doc["security"]) == security, f"Wrong bearer scope: {name}")
        if route not in LEGACY_PUBLIC:
            for code, response in op["responses"].items():
                if not code.startswith("2"):
                    require(response == {"$ref": "#/components/responses/Error"}, f"Unsafe {code} response: {name}")
        require({code for code in op["responses"] if code.startswith("2")} == {success}, f"Wrong status: {name}")
        if method in {"post", "put", "patch"}:
            require("requestBody" in op and closed_request(doc, op["requestBody"]["content"]["application/json"]["schema"]),
                    f"Missing or open JSON input: {name}")
        if name != "events":
            schema = op["responses"][success]["content"]["application/json"]["schema"]
            if "$ref" in schema:
                schema = ref(doc, schema["$ref"])
            require(any(schema.get(k) for k in ("properties", "items", "allOf", "oneOf", "anyOf")),
                    f"Unspecified JSON success response: {name}")
        for param in parameters(doc, op):
            if route in INTRANET:
                require(param["in"] == "path" or (method != "get" and param["in"] == "header"
                        and param["name"] == "Idempotency-Key"), f"Extra intranet parameter: {name}")
            if param["in"] == "path":
                if name in LEGACY or route in INTRANET or param["name"] in {"g", "t", "agent"}:
                    kind = "UUID" if name in {"logout", "revoke_session", "revoke_group_grant", "stop_listener"} else "Identifier"
                    require(param["schema"] == {"$ref": f"#/components/schemas/{kind}"}, f"Wrong path ID: {name}")
                else:
                    wire = validator(doc, param["schema"])
                    require(not any(wire.is_valid(value) for value in ("", ".", "..", "a/b", None)),
                            f"Unchecked path ID: {name}.{param['name']}")
            if param["in"] == "header" and param["name"] == "Idempotency-Key":
                require(param["schema"] == doc["components"]["parameters"]["Key"]["schema"], f"Wrong key: {name}")


def check_fields(wire, data, label, optional=()):
    """Mutate a valid example, including IDs that are legal strings but not legal identifiers."""
    require(wire.is_valid(data), f"Invalid wire example: {label}")
    for field, value in data.items():
        if field not in optional:
            require(not wire.is_valid({k: v for k, v in data.items() if k != field}), f"Missing {label}.{field} allowed")
        if field.endswith("_id"):
            uuids = {"login_id", "session_id", "invitation_id", "request_id", "grant_id"}
            invalid = "not-a-uuid" if field in uuids else ".."
            require(not wire.is_valid({**data, field: invalid}), f"Unchecked {label}.{field}")
        if isinstance(value, list) and value:
            leaked = {**value[0], "token": "unexpected"}
            require(not wire.is_valid({**data, field: [leaked]}), f"Token allowed in {label}.{field}")
    if "membership_epoch" in data:
        require(not wire.is_valid({**data, "membership_epoch": 0}), f"Invalid {label} membership epoch allowed")
    if "expires_at" in data:
        require(not any(wire.is_valid({**data, "expires_at": v}) for v in (-1, 1.5, "tomorrow")),
                f"Invalid {label} Unix deadline allowed")
    if "token" in data:
        require(not any(wire.is_valid({**data, "token": v}) for v in (None, "")), f"Empty {label} token allowed")
    if "status" in data:
        require(not wire.is_valid({**data, "status": "other"}), f"Unknown {label} status allowed")
    # Use well-typed values: rejection must not depend on an invalid role or epoch.
    extra_fields = {"owner_id": "other", "workspace_id": "other", "agent_id": "other",
                    "membership_epoch": 1, "role": "owner", "token": "unexpected",
                    "owner_token": "unexpected", "device_code": "a" * 64, "password": "x" * 12}
    for extra, value in extra_fields.items():
        if extra not in data:
            require(not wire.is_valid({**data, extra: value}), f"Unexpected {label}.{extra} allowed")


def check_identity(doc):
    for name, (method, route, response) in IDENTITY.items():
        op = doc["paths"]["/ant/v1" + route][method]
        if method == "post":
            require(op["requestBody"]["required"], f"Missing body requirement: {name}")
            request = json_wire(doc, op["requestBody"])
            check_fields(request, sample(name), name, ("invitation_id",) if name == "join" else ())
            if name == "join":
                agent = {"agent_id": sample("join")["agent_id"]}
                require(request.is_valid(agent) and request.is_valid({**agent, "invitation_id": None}),
                        "Members may omit or null their invitation")
        else:
            require("requestBody" not in op, f"Unexpected identity body: {name}")
        success = json_wire(doc, op["responses"]["201" if method == "post" else "200"])
        receipt = sample(response)
        require(success.is_valid(receipt), f"Response not accepted at {name}")
        if name not in {"login", "issue_session"}:
            check_fields(success, receipt, response)
            continue

        # The two 201 shapes must be disjoint; only the first may carry a credential.
        kind, initial = ("login", "logged_in") if name == "login" else ("session", "issued")
        first = sample(initial)
        replay = component(doc, SAMPLES[response])
        check_fields(replay, receipt, response)
        check_fields(component(doc, SAMPLES[initial]), first, initial)
        require(first == {**receipt, "token": f"<example only: {kind}>"} and success.is_valid(first),
                f"First {kind} must use a placeholder and match replay metadata")
        require(not replay.is_valid(first), f"A replay may disclose the {kind} token")
        for change in ({"token": None}, {"token": ""}, {"expires_at": "tomorrow"}, {"expires_at": -1}):
            require(not success.is_valid({**receipt, **change}), f"Malformed {kind} issuance allowed")

    groups = json_wire(doc, doc["paths"]["/ant/v1/me/groups"]["get"]["responses"]["200"])
    owner, session = sample("owner_groups"), sample("session_groups")
    check_fields(component(doc, "OwnerGroups"), owner, "owner_groups")
    check_fields(component(doc, "SessionGroups"), session, "session_groups")
    require(groups.is_valid(owner) and groups.is_valid(session)
            and not component(doc, "SessionGroups").is_valid(owner)
            and not component(doc, "OwnerGroups").is_valid(session),
            "Only Owner group discovery must disclose memberships")
    require(not groups.is_valid({**owner, "memberships": [{"group_id": "pd-routing", "role": "admin"}]})
            and not groups.is_valid({"groups": [{**session["groups"][0], "membership_epoch": 0}]}),
            "Invalid group role or epoch")
    error = json_wire(doc, doc["components"]["responses"]["Error"])
    for name in ("unauthenticated", "forbidden"):
        failure = sample(name)
        check_fields(error, failure, name)
        require(failure["code"] == name and failure["retryable"] is False
                and not error.is_valid({**failure, "result": sample("issued")}), "Unsafe authorization error")


def check_intranet(doc):
    """Check the actual request and success schemas, including credential-free branches."""
    requests, replies = {}, {}
    for (method, path), (name, _, success) in INTRANET.items():
        op = doc["paths"][path][method]
        if method == "post":
            requests[name] = json_wire(doc, op["requestBody"])
        replies[name] = json_wire(doc, op["responses"][success])

    def exchange(name, body, *receipts):
        if body is not None:
            check_fields(requests[name], body, name)
        for receipt in receipts:
            check_fields(replies[name], receipt, f"{name} response")

    config = {"mode": "intranet", "origin": "https://ant.example.invalid:8443"}
    exchange("access_config", None, config, {"mode": "local"}, {"mode": "enterprise"})
    for origin in ("http://10.0.1.4:8787", "http://172.16.0.1:1024", "http://192.168.0.10:65535",
                   "http://127.0.0.1:9999"):
        exchange("access_config", None, {**config, "origin": origin})
    for origin in ("http://ant", "http://0.0.0.0:8787", "http://10.0.1.4:80", "http://10.0.0.1:65536",
                   "http://172.32.0.1:8787", "http://192.168.0.300:8787", "http://10.0.0.1:8787/",
                   "http://example.com:8787", "https://", "https://user@ant", "https://ant/path", "https://ant?q",
                   "https://ant#fragment", "https://ant/", "https://ANT", "https://ant:443"):
        require(not replies["access_config"].is_valid({**config, "origin": origin}), "Invalid intranet origin")
    for mode in ("local", "enterprise", "other"):
        require(not replies["access_config"].is_valid({**config, "mode": mode}), "Unexpected origin disclosure")

    login = sample("logged_in")
    credentials = {"owner_id": login["owner_id"], "device_id": login["device_id"], "password": "x" * 12}
    for name in ("access_register", "access_login"):
        exchange(name, credentials, login)
        require(not replies[name].is_valid(sample("login_replay")), "Token-free intranet success on replay")
        wire = requests[name]
        for username in ("a_1", "a" * 48):
            require(wire.is_valid({**credentials, "owner_id": username}), "Valid intranet username rejected")
        for username in ("aa", "a" * 49, "Alice", "1aa", "a.a", "aaa\n"):
            require(not wire.is_valid({**credentials, "owner_id": username})
                    and not replies[name].is_valid({**login, "owner_id": username}), "Invalid intranet username")
        for password in ("\U00010000" * 3, "字" * 4, "x" * 128, "é" * 64):
            require(wire.is_valid({**credentials, "password": password}), "Valid UTF-8 byte length rejected")
        for password in ("x" * 11, "字" * 3, "x" * 129, "é" * 65, None):
            require(not wire.is_valid({**credentials, "password": password}), "Unchecked password byte length")

    device = sample("issue_session")
    short, secret = {"user_code": "A0B1C2D3E4F5"}, {"device_code": "ab12" * 16}
    deadline = {"expires_at": 1800000900}
    challenge = {**short, **secret, **deadline, "interval_seconds": 2}
    exchange("access_devices", device, challenge)
    require(not replies["access_devices"].is_valid({**challenge, "interval_seconds": 1}), "Wrong poll interval")
    ready = {**login, **sample("issued"), "status": "ready"}
    exchange("access_poll", secret, ready, {"status": "pending"}, {"status": "waiting_for_group"},
             {"status": "denied"})
    require(not replies["access_poll"].is_valid({**ready, "status": "pending"}), "Premature session disclosure")
    for field, name, invalid in (("device_code", "access_poll", ["a" * 63, "A" * 64, "g" * 64, "a" * 65]),
                                 ("user_code", "access_review", ["A" * 11, "a" * 12, "G" * 12, "A" * 13])):
        for code in invalid:
            require(not requests[name].is_valid({field: code})
                    and not replies["access_devices"].is_valid({**challenge, field: code}), f"Invalid {field}")

    review = {**device, **short, **deadline, "registered": False, "action": "bind"}
    decision = {**short, "action": "bind", "approve": True}
    exchange("access_review", short, review)
    exchange("access_decide", decision, {"status": "approved"}, {"status": "waiting_for_group"}, {"status": "denied"})
    decide = requests["access_decide"]
    for action in ("connect", "bind", "accept", "request", "create"):
        require(replies["access_review"].is_valid({**review, "action": action})
                and decide.is_valid({**decision, "action": action, "approve": action != "create"}),
                f"Missing device action: {action}")
    require(not replies["access_review"].is_valid({**review, "registered": 1})
            and not replies["access_review"].is_valid({**review, "action": "unknown"})
            and not decide.is_valid({**decision, "action": "create"})
            and not decide.is_valid({**decision, "action": "unknown"})
            and not decide.is_valid({**decision, "approve": 1}), "Unsafe device approval")
    require(doc["components"]["schemas"]["DeviceDecision"]["properties"]["ttl_seconds"]["default"] == 3600
            and all(decide.is_valid({**decision, "ttl_seconds": ttl}) for ttl in (3600, 604800))
            and not any(decide.is_valid({**decision, "ttl_seconds": ttl}) for ttl in (None, 0, 86400, 604801)),
            "Unexpected device session duration")
    active = {**device, "session_id": ready["session_id"], "expires_at": ready["expires_at"]}
    exchange("my_devices", None, {"devices": [active]})
    for change in ({"session_id": "not-a-uuid"}, {"expires_at": -1}, {"login_id": login["login_id"]}):
        require(not replies["my_devices"].is_valid({"devices": [{**active, **change}]}), "Invalid device list")
    exchange("access_disconnect", {}, {"status": "disconnected"})
    approval = {"approval_id": sample("error")["request_id"]}
    limits = {"max_replies_per_hour": 6}
    rule = {"from_agent_id": "colleague", "request": "hello", "answer": "online"}
    allow = {**rule, **limits, "session_id": active["session_id"]}
    exchange("allow_listener", allow, {"status": "approved", **approval})
    exchange("listener_policy", None, {**limits, "rules": [rule], "workspace_id": "intranet",
             "owner_id": "user-b", "membership_epoch": 1, "agent_id": device["agent_id"], "group_id": device["group_id"]})
    exchange("stop_listener", None, {"status": "notify_only"})
    summary = {**approval, **limits, "from_agent_id": rule["from_agent_id"]}
    exchange("my_devices", None, {"devices": [{**active, "listener": summary}]})
    for change in ({"max_replies_per_hour": 101}, {"answer": ""}, {"request": "  "}, {"from_agent_id": ".."}):
        require(not requests["allow_listener"].is_valid({**allow, **change}), "Invalid listener approval")

    agent = {"agent_id": device["agent_id"]}
    request = {"request_id": sample("error")["request_id"]}
    member = {"owner_id": "user-a", "role": "owner", "agents": ["route-a"]}
    team = {"members": [member], "requests": [{**request, **agent, "owner_id": login["owner_id"]}]}
    exchange("team", None, team)
    invalid = {**team["requests"][0], "request_id": "not-a-uuid"}
    require(not replies["team"].is_valid({**team, "requests": [invalid]}), "Missing team request UUID check")
    for change in ({"agents": [".."]}, {"role": "admin"}, {"agents": [agent]}):
        require(not replies["team"].is_valid({**team, "members": [{**member, **change}]}), "Unsafe team member")
    exchange("team_apply", agent, {**request, "status": "pending"})
    exchange("team_review", {**request, "approve": True}, {"status": "joined"}, {"status": "denied"})
    require(not requests["team_review"].is_valid({**request, "approve": "true"}), "Non-boolean team approval")
    exchange("team_leave", {}, {"status": "left"})

    target = {**agent, "group_id": "new-team"}
    grant = {**target, **deadline, "grant_id": sample("invited")["invitation_id"]}
    exchange("issue_group_grant", {**target, "ttl_seconds": 60}, grant)
    issue = requests["issue_group_grant"]
    require(issue.is_valid({**target, "ttl_seconds": 86400})
            and not any(issue.is_valid({**target, "ttl_seconds": ttl}) for ttl in (59, 60.5, 86401)),
            "Unexpected group grant duration")
    exchange("my_group_grants", None, {"grants": [grant]})
    exchange("revoke_group_grant", None, {"status": "revoked"})
    exchange("redeem_group_grant", {"grant_id": grant["grant_id"], "group_id": target["group_id"]},
             {**target, "status": "created"})


def check_mail(doc):
    post = doc["paths"]["/ant/v1/groups/{g}/messages"]["post"]
    require(post["requestBody"]["required"], "Missing message body requirement")
    send = json_wire(doc, post["requestBody"])
    accepted = json_wire(doc, post["responses"]["201"])
    inbox = json_wire(doc, doc["paths"]["/ant/v1/groups/{g}/inbox"]["get"]["responses"]["200"])
    direct, group, task = sample("send"), sample("send_group"), sample("send_task")
    private, reply = sample("send_task_private"), sample("send_thread")
    legacy, page = sample("inbox"), sample("inbox_task")
    for name, message in (("send", direct), ("send_group", group), ("send_task", task),
                          ("send_task_private", private), ("send_thread", reply)):
        check_fields(send, message, name, ("task_id", "thread_id", "reply_to"))
    require(inbox.is_valid(legacy) and inbox.is_valid(page), "Invalid G0 or task inbox page")
    receipt = sample("accepted")
    require(accepted.is_valid(receipt) and set(receipt) == {"status", "message_id", "thread_id"},
            "Expected the original message and thread receipt")
    for field in ("message_id", "thread_id"):
        require(not accepted.is_valid({k: v for k, v in receipt.items() if k != field})
                and not accepted.is_valid({**receipt, field: "not-a-uuid"}), f"Unchecked receipt.{field}")
    for code in ("400", "404", "409"):
        require(post["responses"][code] == {"$ref": "#/components/responses/Error"}, f"Unsafe send error: {code}")

    # JSON Schema cannot compare path, target and parent IDs. Check the shared exchange
    # here; actual membership, visibility and ID matching are enforced by the service.
    parent, = page["deliveries"]
    task_id = task["target"]["id"]
    require(group["target"] == {"kind": "group", "id": sample("created")["group_id"]}
            and task["target"]["kind"] == "task" and "task_id" not in task
            and private["target"] == direct["target"] == {"kind": "agent", "id": sample("joined")["agent_id"]}
            and private["task_id"] == task_id,
            "Wrong group, task or private message example")
    require(all(parent[k] == task[k] for k in ("target", "type", "body"))
            and reply["target"] == parent["target"] and reply["task_id"] == parent["task_id"] == task_id
            and reply["thread_id"] == parent["thread_id"] and reply["reply_to"] == parent["message_id"],
            "Task message, delivery and reply must describe the same exchange")

    for message in (direct, group, task):
        require(send.is_valid({**message, "task_id": None, "thread_id": None, "reply_to": None}),
                "Optional message fields must accept null")
    sender = {"kind": "agent", "id": parent["from_agent_id"]}
    require(send.is_valid({**task, "thread_id": parent["thread_id"]})
            and send.is_valid({**private, "target": sender, "reply_to": parent["message_id"]}),
            "A thread continuation or a private reply may use just one ID")
    schemas = doc["components"]["schemas"]
    types = {"info", "question", "answer", "ack", "note"}
    require(set(schemas["MessageType"]["enum"]) == types
            and set(schemas["MessageTarget"]["properties"]["kind"]["enum"]) == {"agent", "task", "group"},
            "Unexpected message types or target kinds")
    for kind in types:
        require(send.is_valid({**direct, "type": kind}), f"Missing message type: {kind}")
    for field, value in (("from_agent_id", "other"), ("recipients", ["cache-b"]), ("type", "claim"),
                         ("thread_id", "not-a-uuid"), ("reply_to", "not-a-uuid"), ("task_id", ".."),
                         ("body", " \n"), ("body", "a\0b"), ("body", "x" * 65537)):
        require(not send.is_valid({**direct, field: value}), f"Invalid or unexpected send.{field} allowed")

    def delivery_valid(**fields):
        return inbox.is_valid({**legacy, "deliveries": [{**legacy["deliveries"][0], **fields}]})

    require(delivery_valid(target=group["target"]) and delivery_valid(task_id=task_id)
            and delivery_valid(target=private["target"], task_id=task_id), "Optional delivery scope fields")
    require(not send.is_valid({**group, "task_id": task_id})
            and not delivery_valid(target=group["target"], task_id=task_id), "Group mail cannot have a task")
    require(not delivery_valid(task_id=None) and not delivery_valid(task_id="..")
            and not delivery_valid(recipients=["cache-b"]), "Invalid delivery scope or recipient list")
    for target in (None, [sender], {"id": "cache-b"}, {"kind": "agent"}, {**sender, "kind": "user"},
                   {**sender, "id": ".."}, {**sender, "recipients": ["cache-b"]}):
        require(not send.is_valid({**direct, "target": target}) and not delivery_valid(target=target),
                f"Invalid send or inbox target allowed: {target}")

    read = doc["paths"]["/ant/v1/groups/{g}/inbox"]["get"]
    filters = {p["name"]: p for p in parameters(doc, read) if p["in"] == "query"}
    for name, schema in (("after", {"$ref": "#/components/schemas/UUID"}),
                         ("pending", {"type": "boolean"}), ("task_id", {"$ref": "#/components/schemas/Identifier"}),
                         ("limit", {"type": "integer", "minimum": 1, "maximum": 50, "default": 50}),
                         ("wait_ms", {"type": "integer", "minimum": 0, "maximum": 3000, "default": 0})):
        require(not filters[name].get("required") and filters[name]["schema"] == schema, f"Invalid inbox {name}")
    require(inbox.is_valid({**page, "position": 0, "offset_cursor": page["next_cursor"]})
            and inbox.is_valid({**page, "offset_cursor": None})
            and not inbox.is_valid({**page, "position": -1}) and not inbox.is_valid({**page, "offset_cursor": 1}),
            "Unsafe view offset or page cursor")
    asset = {"source_id": "git-methods", "asset_id": "window", "version": "r1"}
    card = {"id": "handoff", "version": 2}
    pins = {"asset_refs": [asset], "context_refs": [card]}
    require(send.is_valid({**direct, "asset_refs": [asset], "context_refs": []})
            and send.is_valid({**task, **pins}) and send.is_valid({**private, **pins})
            and delivery_valid(task_id=task_id, state="queued", **pins), "Valid pinned references rejected")
    for msg in (direct, group, {**direct, "task_id": None}):
        require(not send.is_valid({**msg, **pins}), "Context reference without a task")
    for field, pin, bad_version in (("asset_refs", asset, 1), ("context_refs", card, "2")):
        for invalid in (None, [pin, pin], [{"version": bad_version}], [{**pin, "version": bad_version}],
                        [{**pin, "body": "not a pin"}]):
            change = {field: invalid}
            require(not send.is_valid({**task, **change}) and not delivery_valid(task_id=task_id, **change),
                    f"Invalid {field} permitted")
    require(all(not delivery_valid(state=s) for s in ("other", "revoked", "expired"))
            and not delivery_valid(context_refs=[card]), "Unsafe delivery")


def check_resolve(doc):
    resolve = doc["paths"]["/ant/v1/operations/resolve"]["post"]
    op = json_wire(doc, resolve["requestBody"])
    result = json_wire(doc, resolve["responses"]["200"])
    target = {"group_id": "pd-routing", "operation": "send_message"}
    require(op.is_valid(target) and not op.is_valid({**target, "item_id": "item-1"}), "Wrong resolve scope")
    reply = sample("send_thread")
    for field in ("target", "task_id", "thread_id", "reply_to"):
        require(not op.is_valid({**target, field: reply[field]}), f"Send resolution must not require or accept {field}")
    claim = {**target, "operation": "claim_item", "task_id": "t-42", "item_id": "item-1"}
    require(op.is_valid(claim) and not op.is_valid({**claim, "agent_id": "cache-b"}), "Wrong claim scope")

    owner = sample("owner_operation")
    check_fields(op, owner, "owner_operation")
    require(owner == {"operation": "owner", "action": "issue_session"}
            and sample("owner_resolution") == {"status": "committed", "result": sample("session_replay")},
            "Session resolution must match the token-free replay")
    require(not op.is_valid({**owner, "group_id": "pd-routing"}) and not op.is_valid({**claim, "action": "join"}),
            "Owner and agent resolve scopes must not mix")
    actions = doc["components"]["schemas"]["OwnerOperation"]["properties"]["action"]["enum"]
    require(set(actions) == OWNER_ACTIONS.keys(), "Only the eight Owner commands can be resolved")
    for action in ("login", "logout", "send_message", "claim_item", "unknown"):
        require(not op.is_valid({**owner, "action": action}), f"Unexpected Owner resolution: {action}")
    for action in OWNER_ACTIONS:
        require(op.is_valid({"operation": "owner", "action": action}), f"Missing Owner resolution: {action}")
    legacy, status_only = component(doc, "Resolution"), component(doc, "ActionResolution")
    action = {"operation": "action", "action": "create_task", "target": "tasks", "group_id": "pd-routing"}
    check_fields(op, action, "action_operation")
    require(op.is_valid({**action, "target": "tasks/t-42/plans"})
            and all(not op.is_valid({**action, "target": t}) for t in ("", "../tasks", "tasks//a", "a" * 129))
            and not op.is_valid({**action, "task_id": "t-42"}),
            "Action lookup must supply only the original name, group and canonical target")
    for status in ("committed", "unknown"):
        envelope = {"status": status}
        check_fields(status_only, envelope, "action_resolution")
        require(result.is_valid(envelope) and not result.is_valid({**envelope, "token": "unexpected"}),
                "Unsafe action status")
    for response in ["accepted", "claimed", *(receipt for _, _, receipt in OWNER_ACTIONS.values())]:
        receipt = sample(response)
        committed = {"status": "committed", "result": receipt}
        require(result.is_valid(committed) and legacy.is_valid(committed) and not status_only.is_valid(committed),
                f"Wrong resolution scope: {response}")
        require(not result.is_valid({**committed, "token": "unexpected"})
                and not result.is_valid({**committed, "result": {**receipt, "token": "unexpected"}}),
                f"Resolve can disclose a token: {response}")
    for response in ("logged_in", "login_replay", "logged_out", "issued"):
        require(not result.is_valid({"status": "committed", "result": sample(response)}),
                f"Unexpected resolve receipt: {response}")
    require(result.is_valid(sample("unknown")) and legacy.is_valid(sample("unknown"))
            and not legacy.is_valid({"status": "committed"})
            and not result.is_valid({"status": "unknown", "result": sample("session_replay")})
            and not result.is_valid({"status": "unknown", "token": "unexpected"}), "Unsafe resolution envelope")


def check_ingest(ingest, ops):
    expected = {
        "ingest_capabilities": ("get", "/capabilities", {"200"}),
        "get_tracked_revision": ("get", "/tracked", {"200"}),
        "propose_revision": ("post", "/changes", {"200"}),
        "claim_preview": ("post", "/previews/claim", {"200", "204"}),
        "submit_manifest": ("post", "/previews/{preview}/manifest", {"204"}),
        "claim_run": ("post", "/runs/claim", {"200", "204"}),
        "get_run": ("get", "/runs/{run}", {"200"}),
        "renew_run": ("post", "/runs/{run}/renew", {"200"}),
        "put_batch": ("post", "/runs/{run}/batches", {"200"}),
        "complete_run": ("post", "/runs/{run}/complete", {"202"}),
        "report_failure": ("post", "/runs/{run}/fail", {"204"}),
    }
    require(ingest["x-enabled"] is True and ops.keys() == expected.keys(), "Missing or unexpected import operation")
    server, = ingest["servers"]
    url = urlsplit(server["url"])
    require(url.scheme in {"http", "https"} and url.hostname in {"127.0.0.1", "::1", "localhost"}
            and url.port and url.username is None and not url.query and not url.fragment and url.path in {"", "/"},
            "Imports require a separate loopback listener")
    auth = ingest["components"]["securitySchemes"]["siteIdentity"]
    require(ingest["security"] == [{"siteIdentity": []}] and auth["type"] == "http" and auth["scheme"] == "bearer",
            "Imports require a dedicated site bearer")
    for name, (method, route, success) in expected.items():
        path = "/ingest/v1" + route
        require(ops[name] == (method, path), f"Wrong import route: {name}")
        op = ingest["paths"][path][method]
        require(op.get("security", ingest["security"]) == ingest["security"], f"Wrong import identity: {name}")
        require({c for c in op["responses"] if c.startswith("2")} == success, f"Wrong import status: {name}")
    manifest = ingest["paths"]["/ingest/v1/previews/{preview}/manifest"]["post"]["requestBody"]
    preview = json_wire(ingest, manifest)
    entry = {"asset_id": "method", "digest": "1" * 64, "size_bytes": 42,
             "kind": "method", "locator": "methods/window.md"}
    data = {"lease_epoch": 2, "source_revision": "rev-a", "manifest_digest": "a" * 64, "selected": [entry]}
    require(preview.is_valid(data) and component(ingest, "Manifest").is_valid(data), "Invalid preview metadata")
    for key in entry:
        require(not preview.is_valid({**data, "selected": [{k: v for k, v in entry.items() if k != key}]}),
                f"Manifest accepts missing {key}")
    for extra in ("body", "content", "token"):
        require(not preview.is_valid({**data, "selected": [{**entry, extra: "x"}]}), "Preview must be metadata-only")


def check_model(model, ops):
    require(model["x-enabled"] is False and ops == {"model_chat_completion": ("post", "/model/v1/chat/completions")},
            "The optional model gateway must remain separate and off by default")
    chat = model["paths"]["/model/v1/chat/completions"]["post"]
    require(chat.get("security", model["security"]) == [{"agentSession": [], "ownerLogin": []}],
            "Model requests require both Agent and Owner credentials")
    request = chat["requestBody"]
    require(json_wire(model, request).is_valid(request["content"]["application/json"]["example"]),
            "Invalid synthetic model request")
    stream = chat["responses"]["200"]["content"]["text/event-stream"]["example"]
    frames = [line.removeprefix("data: ") for line in stream.splitlines() if line]
    chunk = component(model, "ChatChunk")
    require(len(frames) > 1 and frames[-1] == "[DONE]" and all(chunk.is_valid(json.loads(x)) for x in frames[:-1]),
            "Invalid synthetic model stream")


def check_compat(doc):
    """Validate both the old fixtures and the current operation-level schemas."""
    old = d03()
    caps = old["capabilities"]
    now = sample("capabilities")
    discovery = component(doc, "Capabilities")
    require(discovery.is_valid(caps) and set(caps["features"]) <= set(now["features"])
            and all(caps[k] == now[k] for k in ("api_version", "event_schema_versions", "min_client_version")),
            "D03 clients must still negotiate the shared protocol")
    require(discovery.is_valid({**caps, "features": ["inbox"], "event_schema_versions": [], "future": True})
            and not discovery.is_valid({**caps, "api_version": "2"}), "Discovery must allow a feature subset in v1")
    for name in ("send", "accepted", "inbox", "claim", "claimed", "event"):
        require(old[name] == sample(name), f"D03 sample changed: {name}")
    for name, request, status, response in (("send_message", "send", "201", "accepted"),
                                            ("claim_item", "claim", "200", "claimed")):
        method, path = LEGACY[name]
        op = doc["paths"][path][method]
        require(json_wire(doc, op["requestBody"]).is_valid(old[request])
                and json_wire(doc, op["responses"][status]).is_valid(old[response]),
                f"Broken D03 exchange: {name}")
    event = component(doc, "Event")
    require(event.is_valid(old["event"]) and event.is_valid(old["claim_event"]), "Missing v1 notification")
    for invalid in ({"type": "future.critical"}, {"schema_version": 2}, {"position": 0}, {"body": "unexpected"}):
        require(not event.is_valid({**old["event"], **invalid}), "Unrecognized or unsafe event accepted")


def check_contracts():
    doc, ingest = spec("ant"), spec("ingest")
    require(urlsplit(ingest["servers"][0]["url"]).port != urlsplit(doc["servers"][0]["url"]).port,
            "Ingest must not use the collaboration listener")
    if (CONTRACTS / "model.openapi.yaml").exists():
        spec("model")
    require({p.stem for p in (CONTRACTS / "examples").glob("*.json")} == SAMPLES.keys(), "Update shared examples")
    for filename, schema in SAMPLES.items():
        require(component(doc, schema).is_valid(sample(filename)), f"Invalid {filename}.json for {schema}")
    event = doc["paths"]["/ant/v1/events"]["get"]["responses"]["200"]["content"]["text/event-stream"]
    frame = dict(line.split(": ", 1) for line in event["example"].strip().splitlines())
    require(event["x-event-schema"] == {"$ref": "#/components/schemas/Event"}
            and frame["id"] == sample("event")["event_id"] and json.loads(frame["data"]) == sample("event"),
            "SSE framing or sample mismatch")
    error = json_wire(doc, doc["components"]["responses"]["Error"])
    for code, retryable in (("conflict", False), ("limited", True)):
        failure = {**sample("error"), "code": code, "retryable": retryable}
        check_fields(error, failure, code)
        require(not error.is_valid({**failure, "retryable": not retryable}), f"Unsafe retry policy: {code}")

    # Actor, audience and task fields cannot be smuggled into a different operation.
    send = component(doc, "SendMessage")
    require(not send.is_valid({**sample("send"), "from_agent_id": "other"}), "Spoofed sender allowed")
    check_mail(doc)
    check_identity(doc)
    check_intranet(doc)
    check_resolve(doc)
    check_compat(doc)
    collaboration, internal = (sum(map(len, api["paths"].values())) for api in (doc, ingest))
    print(f"OpenAPI: {collaboration} collaboration operations "
          f"(intranet fragment: {len(INTRANET_PUBLIC)} public, {len(INTRANET) - len(INTRANET_PUBLIC)} authenticated), "
          f"{internal} isolated imports, {len(SAMPLES)} shared examples OK")
    return doc, ingest


def check_migration(name, folder):
    """Check simple, named DDL pairs. SQLx exercises populated upgrade and rollback separately."""
    up, down = (re.sub(r"--[^\n]*", "", (folder / f"{name}.{direction}.sql").read_text().lower())
                for direction in ("up", "down"))
    added = Counter(re.findall(r"\b(?:create|add)\s+(table|view|column)\s+(\w+)", up))
    dropped = Counter(re.findall(r"\bdrop\s+(column)\s+(\w+)", down))
    # An in-place function fix keeps its ACL; undo must replace the same signature.
    for sql, changes in ((up, added), (down, dropped)):
        for signature in re.findall(r"\bcreate\s+or\s+replace\s+function\s+(\w+\s*\([^()]*\))", sql):
            changes[("function", " ".join(signature.split()))] += 1
    # One DROP TABLE/VIEW can name several objects, including across newlines.
    for kind, names in re.findall(r"\bdrop\s+(table|view)\s+([^;]+);", down):
        dropped.update((kind, part.strip()) for part in names.split(","))
    require(added and added == dropped,
            f"Unpaired DDL in {name}: missing {dict(added - dropped)}, extra {dict(dropped - added)}")


def check_design_routes(markdown, *specs):
    """Check the design's v1 inventory against all three listeners, including query names."""
    _, start, rest = markdown.partition('<a id="contracts"></a>')
    section, end, _ = rest.partition('<a id="client-ux"></a>')
    require(start and end, "Missing design API section")
    expected = {(method.upper(), path): (api, op)
                for api in specs for path, methods in api["paths"].items() for method, op in methods.items()}
    seen = set()
    for verb, route in re.findall(r"^(GET|POST|PUT|PATCH|DELETE) +(/\S+)", section, re.M):
        path, _, query = route.partition("?")
        if path not in {"/healthz", "/readyz"} and not path.startswith(("/ingest/", "/model/")):
            path = "/ant/v1" + path
        require((verb, path) in expected, f"Undeclared route in design: {verb} {route}")
        api, op = expected[verb, path]
        keys = {param["name"] for param in parameters(api, op) if param["in"] == "query"}
        if query:
            for arg in query.split("&"):
                require(arg.partition("=")[0] in keys, f"Unknown query parameter in design: {route}")
        require((verb, path) not in seen, f"Repeated route in design: {verb} {path}")
        seen.add((verb, path))
    require(seen == expected.keys(), f"Undocumented operations: {sorted(expected.keys() - seen)}")
    return len(seen)


def check_baseline(contracts=None):
    lab = tomllib.loads((ROOT / "docs/ready/versions.lock").read_text())["lab"]
    rust = tomllib.loads((ROOT / "rust-toolchain.toml").read_text())["toolchain"]
    console = json.loads((ROOT / "apps/console/package.json").read_text())
    require(rust["channel"] == lab["rust"], "Update PRE04 Rust baseline")
    require(console["packageManager"] == "pnpm@" + lab["pnpm"], "Update PRE04 pnpm baseline")
    doc, ingest = contracts or (spec("ant"), spec("ingest"))
    require(lab["protocol"] == doc["info"]["version"] == ingest["info"]["version"],
            "Check protocol version against PRE04")
    require(lab["event_schema"] == sample("event")["schema_version"], "Update PRE04 event version")
    design = (ROOT / "docs/agent-ant-memory-design.md").read_text(encoding="utf-8")
    routes = check_design_routes(design, doc, ingest, spec("model"))
    print(f"Design: {routes} documented HTTP operations match OpenAPI")
    require(lab["migration"] == MIGRATIONS[-1], "Update PRE04 migration baseline")
    folder = ROOT / "db/migrations"
    expected = {f"{name}.{direction}.sql" for name in MIGRATIONS for direction in ("up", "down")}
    actual = {p.name for p in folder.glob("*.sql") if p.is_file()}
    require(actual == expected, f"Missing or unexpected migrations: {sorted(expected ^ actual)}")
    for name in MIGRATIONS:
        check_migration(name, folder)

    # A reproducible input identifier without recording messages or environment variables.
    inputs = [ROOT / "docs/ready/sources.yaml", *(ROOT / "tests/lab").rglob("*.sql"), *folder.glob("*.sql"),
              *(ROOT / "db/grants").glob("*.sql"), ROOT / "deploy/compose/local.sql",
              *(ROOT / "tests/fixtures").rglob("*"), *(ROOT / "tests/contracts").glob("*.json"), *CONTRACTS.rglob("*")]
    digest = sha256()
    for path in sorted(p for p in inputs if p.is_file()):
        digest.update(path.relative_to(ROOT).as_posix().encode() + b"\0")
        digest.update(sha256(path.read_bytes()).digest())
    print("Synthetic inputs SHA-256:", digest.hexdigest())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    options = parser.add_mutually_exclusive_group()
    options.add_argument("--bundle", choices=("ant", "ingest", "model"), nargs="?", const="ant",
                         help="print one standalone validated OpenAPI document to stdout")
    options.add_argument("--wire-only", action="store_true", help="validate wire contracts without Cargo or SQL")
    args = parser.parse_args()
    if args.bundle:
        yaml.safe_dump(spec(args.bundle), sys.stdout, sort_keys=False, allow_unicode=True)
    elif args.wire_only:
        check_contracts()
    else:
        check_dependencies()
        check_baseline(check_contracts())
