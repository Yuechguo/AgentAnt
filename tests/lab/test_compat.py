"""D34: D03 wire fixtures against today's client and proxy, not historical binaries."""

from copy import deepcopy
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import unittest

import yaml

from sandbox import BIN, ROOT, clean_env
from test_service import CLAIM, CLAIM_TARGET, EVENTS, GROUP, INBOX, RESOLVE, SEND, SEND_TARGET, LabCase
from tests.contracts.check import (
    CONTRACTS, LEGACY, ContractLoader, add_part, check_compat, check_document, check_public, check_refs,
    check_design_routes, d03, load_yaml, sample,
)

CAPS = "/ant/v1/capabilities"
GROUPS = "/ant/v1/me/groups"


class ContractBundle(unittest.TestCase):
    def test_design_rejects_wrong_methods_parameters_duplicates_and_omissions(self):
        marker = '<a id="contracts"></a>\n{}\n<a id="client-ux"></a>'
        route = "GET /groups/{g}/inbox?after={cursor}"
        ingress = "POST /ingest/v1/changes"
        ant = {"paths": {"/ant/v1/groups/{g}/inbox": {
            "get": {"parameters": [{"name": "after", "in": "query"}]},
        }}}
        site = {"paths": {"/ingest/v1/changes": {"post": {}}}}
        inventory = route + "\n" + ingress
        self.assertEqual(check_design_routes(marker.format(inventory), ant, site), 2)
        for bad in (inventory.replace("GET", "PUT"), inventory.replace("after", "offset"),
                    inventory + "\n" + ingress, route):
            with self.assertRaises(ValueError):
                check_design_routes(marker.format(bad), ant, site)

    def test_standalone_export_keeps_every_fragment_and_the_old_exchanges(self):
        output = subprocess.check_output(
            [sys.executable, "-B", "tests/contracts/check.py", "--bundle", "ant"], cwd=ROOT, timeout=30,
        )
        doc = yaml.load(output, Loader=ContractLoader)
        expected = dict(LEGACY)
        for path in sorted((CONTRACTS / "parts").glob("*.yaml")):
            part = load_yaml(path)
            for route, verbs in part["paths"].items():
                self.assertEqual(doc["paths"][route], verbs, route)
                for method, op in verbs.items():
                    self.assertNotIn(op["operationId"], expected)
                    expected[op["operationId"]] = (method, route)
            for group, components in part.get("components", {}).items():
                for name, schema in components.items():
                    self.assertEqual(doc["components"][group][name], schema)
        self.assertGreater(len(expected), len(LEGACY))
        self.assertEqual(check_document(doc), expected)
        check_compat(doc)

    def test_fragments_cannot_shadow_the_base_or_import_external_components(self):
        with self.assertRaisesRegex(ValueError, "Duplicate key"):
            yaml.load("paths: {}\npaths: {}\n", Loader=ContractLoader)
        doc = load_yaml(CONTRACTS / "ant.openapi.yaml")
        paths = {"/ant/v1/me/new": {}}
        for part in (
            {"paths": {LEGACY["inbox"][1]: {}}},
            {"paths": {"/ingest/v1/runs": {}}},
            {"paths": paths, "security": []},
            {"paths": paths, "components": {"schemas": {"AssetRef": {}}}},
            {"paths": paths, "components": {"securitySchemes": {}}},
        ):
            with self.assertRaises(ValueError):
                add_part(deepcopy(doc), part, "test.yaml")
        for pointer in ("other.yaml#/components/schemas/X", "#/components/schemas/Missing"):
            with self.assertRaises(ValueError):
                check_refs(doc, {"schema": {"$ref": pointer}})

    def test_new_writes_cannot_bypass_path_key_auth_or_error_checks(self):
        doc = load_yaml(CONTRACTS / "ant.openapi.yaml")
        route = "/ant/v1/groups/{g}/compat-probe"
        probe = deepcopy(doc["paths"][LEGACY["send_message"][1]]["post"])
        probe["operationId"] = "compat_probe"
        probe["responses"]["200"] = probe["responses"].pop("201")
        doc["paths"][route] = {"patch": probe}
        check_public(doc, check_document(doc))
        for change in (
            {"operationId": "inbox"}, {"parameters": probe["parameters"][:-1]},
            {"parameters": probe["parameters"][1:]}, {"security": [{"ownerBearer": []}]},
            {"responses": {"200": probe["responses"]["200"]}},
            {"responses": {"201": probe["responses"]["200"], "default": probe["responses"]["default"]}},
        ):
            doc["paths"][route] = {"patch": {**probe, **change}}
            with self.assertRaises(ValueError):
                check_public(doc, check_document(doc))


def frame(event):
    return f"id: {event['event_id']}\ndata: {json.dumps(event)}\n\n"


class FixtureHandler(BaseHTTPRequestHandler):
    """Loopback-only response script. Retain no bearer, and never log a request."""

    def log_message(self, *_):
        pass

    def reply(self):
        self.server.calls.append((self.command, self.path, "Authorization" in self.headers,
                                  self.headers.get("Last-Event-ID")))
        if self.command == "POST":
            body = self.rfile.read(int(self.headers["Content-Length"]))
            self.server.posts.append((self.path, self.headers.get("Idempotency-Key"), json.loads(body)))
        code, value = self.server.replies.get((self.command, self.path), (404, {}))
        stream = isinstance(value, str)
        payload = (value if stream else json.dumps(value)).encode()
        self.send_response(code)
        self.send_header("Content-Type", "text/event-stream" if stream else "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    do_GET = do_POST = reply


class ClientCompatibility(unittest.TestCase):
    """Run the built CLI on an explicit fixture, without PostgreSQL or inherited configuration."""

    def setUp(self):
        self.old = d03()
        self.server = self.enterContext(HTTPServer(("127.0.0.1", 0), FixtureHandler))
        self.server.calls, self.server.posts = [], []
        self.server.replies = {
            ("GET", CAPS): (200, self.old["capabilities"]),
            ("GET", GROUPS): (200, sample("session_groups")),
            ("GET", INBOX): (200, self.old["inbox"]),
            ("GET", EVENTS): (200, frame(self.old["event"])),
            ("POST", SEND): (201, self.old["accepted"]),
            ("POST", RESOLVE): (200, {"status": "committed", "result": self.old["accepted"]}),
        }
        thread = threading.Thread(target=self.server.serve_forever, args=(0.05,))
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(self.server.shutdown)
        home = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="ant-d34-")))
        self.env = {**clean_env(home), "ANTCOLONY_URL": f"http://127.0.0.1:{self.server.server_port}",
                    "ANTCOLONY_TOKEN": "d34-fixture-only"}

    def cli(self, *args, status=0, text=""):
        result = subprocess.run(
            [BIN / "antcolony", "--json", "--non-interactive", *args], cwd=ROOT, env=self.env,
            input=text, capture_output=True, text=True, timeout=10,
        )
        self.assertFalse(self.env["ANTCOLONY_TOKEN"] in result.stdout + result.stderr)
        self.assertEqual(result.returncode, status, args[0])
        self.assertFalse(result.stdout and result.stderr)
        return json.loads(result.stdout or result.stderr)

    def test_d03_exchange_ignores_optional_response_fields_and_omits_new_request_fields(self):
        self.old["capabilities"]["future_hint"] = True
        self.assertEqual(self.cli("capabilities"), d03()["capabilities"])
        self.old["inbox"]["deliveries"][0]["future_hint"] = True
        self.assertEqual(self.cli("inbox", "pd-routing"), d03()["inbox"])
        message = self.old["send"]
        receipt = self.cli("send", "pd-routing", "cache-b", message["type"], "--body", message["body"], "--key", "d03")
        self.assertEqual(receipt, self.old["accepted"])
        resolved = self.cli("resolve", "send_message", "pd-routing", "--key", "d03")
        self.assertEqual(resolved, {"status": "committed", "result": receipt})
        self.assertEqual(self.server.posts, [(SEND, "d03", message), (RESOLVE, "d03", SEND_TARGET)])

    def test_d03_read_commands_keep_their_fields_on_an_extended_v1_response(self):
        self.server.replies["GET", CAPS] = (200, sample("capabilities"))
        old = self.old["inbox"]
        delivery, = old["deliveries"]
        self.server.replies["GET", INBOX] = (200, {
            **old, "position": 0, "offset_cursor": "00000000-0000-4000-8000-000000000034",
            "deliveries": [{**delivery, "state": "queued", "asset_refs": [], "context_refs": []}],
        })
        caps = self.cli("capabilities")
        self.assertLessEqual(set(self.old["capabilities"]["features"]), set(caps["features"]))
        page = self.cli("inbox", "pd-routing")
        self.assertEqual((page["view_id"], page["next_cursor"]), (old["view_id"], old["next_cursor"]))
        received, = page["deliveries"]
        self.assertEqual({key: received[key] for key in delivery}, delivery)
        end = {"view_id": old["view_id"], "next_cursor": None, "deliveries": []}
        self.server.replies["GET", f"{INBOX}?after={old['next_cursor']}"] = (200, end)
        self.assertEqual(self.cli("inbox", "pd-routing", "--after", page["next_cursor"]), end)
        self.assertFalse(self.server.posts)

    def test_incompatible_discovery_stops_at_public_endpoint(self):
        for change in ({"api_version": "2"}, {"min_client_version": "0.10.0"}, {"event_schema_versions": [2]}):
            with self.subTest(change=change):
                self.server.calls.clear()
                self.server.replies["GET", CAPS] = (200, {**self.old["capabilities"], **change})
                self.assertEqual(self.cli("capabilities", status=4)["code"], "resync_required")
                self.assertEqual(self.server.calls, [("GET", CAPS, False, None)])

    def test_missing_features_keep_mail_but_never_drop_a_pin_or_attempt_resume(self):
        status = self.cli("status")
        self.assertEqual(status["next"], "inbox")
        for field in ("tasks", "pending", "unread", "knowledge_available"):
            self.assertIsNone(status[field])
        delivery = self.old["inbox"]["deliveries"][0]["delivery_id"]
        for feature, command in (
            ("tasks", ("resume", "--task", "t-42")),
            ("receipts", ("inbox", "pd-routing", "--pending")),
            ("receipts", ("receipt", delivery, "read", "--key", "ack")),
            ("pinned_references", ("send", "pd-routing", "cache-b", "question", "--input", "-",
                                   "--ref", "git-methods/window@r1", "--key", "pin")),
        ):
            failure = self.cli(*command, status=4, text="synthetic")
            self.assertEqual(failure["code"], "unsupported_feature")
            self.assertIn(feature, failure["safe_message"])
            self.assertIn("upgrade", failure["safe_message"].lower())
        self.assertTrue(all(method == "GET" and path in {CAPS, GROUPS}
                            for method, path, _, _ in self.server.calls))
        self.assertEqual(self.cli("inbox", "pd-routing"), self.old["inbox"])

    def test_legacy_resolve_cannot_treat_an_action_status_as_a_send_receipt(self):
        command = ("resolve", "send_message", "pd-routing", "--key", "d03")
        self.server.replies["POST", RESOLVE] = (200, {"status": "unknown"})
        self.assertEqual(self.cli(*command, status=6), {"status": "unknown"})
        self.server.replies["POST", RESOLVE] = (200, {"status": "committed"})
        failure = self.cli(*command, status=5)
        self.assertEqual(failure["code"], "invalid_response")
        self.assertEqual(self.server.posts, [(RESOLVE, "d03", SEND_TARGET)] * 2)

    def test_action_resolve_sends_the_exact_scope_and_never_replays_the_write(self):
        self.server.replies["GET", CAPS] = (200, sample("capabilities"))
        lookup = {"operation": "action", "group_id": "pd-routing", "action": "create_task", "target": "tasks"}
        command = ("resolve", "action", "create_task")
        for result, exit_code in (("unknown", 6), ("committed", 0)):
            self.server.replies["POST", RESOLVE] = (200, {"status": result})
            self.assertEqual(self.cli(*command, "tasks", "--key", "task", status=exit_code), {"status": result})
        invalid = self.cli(*command, "../tasks", "--key", "task", status=2)
        self.assertEqual(invalid["code"], "invalid_input")
        self.assertEqual(self.server.posts, [(RESOLVE, "task", lookup)] * 2)

    def test_event_resync_preserves_last_processed_id_and_never_skips_to_a_valid_tail(self):
        first = self.cli("watch", "--once")
        self.assertEqual(first, self.old["event"])
        second = self.old["claim_event"]
        watch = ("watch", "--once", "--last-event-id", first["event_id"])
        for bad in (frame({**second, "schema_version": 2}), frame({**second, "type": "future.critical"}),
                    ": resync_required\nretry: 750\n\n"):
            self.server.replies["GET", EVENTS] = (200, bad + frame(second))
            failure = self.cli(*watch, status=4)
            self.assertEqual(failure["code"], "resync_required")
            self.assertNotIn("event_id", failure)
        # Explicit refresh, not an implicit resubscription or a message acknowledgement.
        self.assertEqual(self.cli("inbox", "pd-routing"), self.old["inbox"])
        self.server.replies["GET", EVENTS] = (200, frame(second))
        self.assertEqual(self.cli(*watch), second)
        cursors = [last for _, path, _, last in self.server.calls if path == EVENTS]
        self.assertEqual(cursors, [None] + [first["event_id"]] * 4)
        self.assertFalse(self.server.posts)


class CollectorCompatibility(unittest.TestCase):
    def test_site_discovery_precedes_claim_and_source_access(self):
        from test_collector import Receiver, invoke

        home = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="ant-d34-site-")))
        token = "d34-site-fixture-only-not-a-real-credential"
        site = Receiver(self, token)
        env = {**clean_env(home), "ANTCOLONY_SITE_TOKEN": token, "ANTCOLONY_INGEST_URL": site.url}
        minimum = {"api_version": "1", "max_batch_bytes": 262144, "max_items": 128}
        for change in ({"api_version": "2"}, {"max_batch_bytes": 0}, {"max_items": 0}):
            site.expect("GET", "capabilities", 200, {**minimum, **change})
            result = invoke("preview", "svc-results", home / "never-opened", env=env)
            self.assertTrue(site.valid and not site.expected)
            self.assertFalse(result.stdout or token in result.stderr)
            self.assertEqual(result.returncode, 1)
            self.assertEqual(json.loads(result.stderr), {"error": "incompatible_ingest"})
        site.expect("GET", "capabilities", 200, minimum)
        site.expect("POST", "previews/claim", 204)
        idle = invoke("preview", "svc-results", home / "never-opened", env=env)
        self.assertTrue(site.valid and not site.expected)
        self.assertFalse(idle.stderr or token in idle.stdout)
        self.assertEqual(idle.returncode, 0)
        self.assertEqual(json.loads(idle.stdout), {"state": "idle"})


class ProxyCompatibility(LabCase):
    def read_event(self, expected, last=None):
        conn = self.open_request(EVENTS, "cache-b", last=last)
        try:
            with conn.getresponse() as stream:
                self.assertEqual(stream.status, 200)
                event_id = stream.readline().decode().strip().removeprefix("id: ")
                body = json.loads(stream.readline().decode().removeprefix("data: "))
                self.assertEqual(stream.readline().strip(), b"")
                self.assertEqual(body, {**expected, "event_id": event_id})
                return event_id
        finally:
            conn.close()

    def test_d03_intents_and_empty_extensions_share_the_original_receipt(self):
        old = d03()
        caps = self.request(CAPS, None)
        self.assertLessEqual(set(old["capabilities"]["features"]), set(caps["features"]))
        for name in ("api_version", "min_client_version", "event_schema_versions"):
            self.assertEqual(caps[name], old["capabilities"][name])
        sent = self.request(SEND, data=old["send"], key="d03", status=201)
        replay = self.request(SEND, "second-device", {**old["send"], "asset_refs": [], "context_refs": []},
                              "d03", status=201)
        self.assertEqual(sent, replay)
        self.assertEqual(self.request(RESOLVE, data=SEND_TARGET, key="d03"), {"status": "committed", "result": sent})
        page = self.request(INBOX, "cache-b")
        delivery, = page["deliveries"]
        self.assertLessEqual(old["inbox"]["deliveries"][0].keys(), delivery.keys())
        self.assertEqual((delivery["message_id"], delivery["thread_id"]), (sent["message_id"], sent["thread_id"]))
        self.assertEqual((delivery["seq"], delivery["state"], page["position"]), (1, "queued", 0))
        first = self.read_event(old["event"])
        self.assertEqual(self.request(CLAIM, "cache-b", old["claim"], "d03"), old["claimed"])
        self.assertEqual(self.request(RESOLVE, "cache-b", CLAIM_TARGET, "d03"),
                         {"status": "committed", "result": old["claimed"]})
        self.assertNotEqual(first, self.read_event(old["claim_event"], last=first))

    def test_action_lookup_is_scoped_and_never_returns_the_write_payload(self):
        lookup = {"operation": "action", "group_id": "pd-routing", "action": "create_task", "target": "tasks"}
        data = {"task_id": "compat", "participants": ["route-a", "cache-b"]}
        self.assertEqual(self.request(RESOLVE, data=lookup, key="task"), {"status": "unknown"})
        written = self.request(GROUP + "/tasks", data=data, key="task")
        self.assertEqual(self.request(RESOLVE, "second-device", lookup, "task"), {"status": "committed"})
        for actor, body, key in (("route-a", lookup, "other"), ("cache-b", lookup, "task"),
                                 ("route-a", {**lookup, "target": "tasks/other"}, "task"),
                                 ("route-a", {**lookup, "action": "other"}, "task")):
            self.assertEqual(self.request(RESOLVE, actor, body, key), {"status": "unknown"})
        self.assertEqual(self.request(GROUP + "/tasks", data=data, key="task"), written)

    def test_action_lookup_requires_canonical_identifiers_and_target(self):
        lookup = {"operation": "action", "group_id": "pd-routing", "action": "create_task", "target": "tasks"}
        longest = "/".join(["a" * 128] * 7 + ["b" * 121])
        for field, values in (
            ("group_id", ("", "..", "group/other")),
            ("action", ("", ".", "task/create", "a" * 129)),
            ("target", ("", "/tasks", "tasks/", "tasks//x", "./tasks", "tasks/..", "tasks/./x",
                        "tasks/例", "tasks?q=x", "tasks/" + "a" * 129, longest + "b")),
        ):
            for value in values:
                with self.subTest(field=field, value=value[:32]):
                    error = self.request(RESOLVE, data={**lookup, field: value}, key="task", status=400)
                    self.assertEqual(error["code"], "invalid_request")
        for target in ("x", "tasks/v1.2/foo_bar:1-2", longest):
            valid = {**lookup, "action": "a" * 128, "target": target}
            self.assertEqual(self.request(RESOLVE, data=valid, key="task"), {"status": "unknown"})
        self.request(RESOLVE, data={**lookup, "group_id": "isolated-lab"}, key="task", status=404)
        self.assertEqual(self.sql("SELECT count(*) FROM action_receipts"), "0")
