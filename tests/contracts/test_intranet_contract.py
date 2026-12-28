"""Offline regression tests for the intranet fragment's narrow access exceptions."""

from copy import deepcopy
import unittest

from tests.contracts.check import CONTRACTS, add_part, check_document, check_public, load_yaml, parameters, spec


class IntranetContract(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.base = load_yaml(CONTRACTS / "ant.openapi.yaml")
        cls.part = load_yaml(CONTRACTS / "parts" / "intranet.yaml")
        cls.doc = spec("ant")
        cls.ops = {op["operationId"]: (verb, path)
                   for path, methods in cls.doc["paths"].items() for verb, op in methods.items()}

    def test_exact_public_and_agent_exceptions(self):
        public = {("get", "/ant/v1/access/config"), ("post", "/ant/v1/access/register"),
                  ("post", "/ant/v1/access/login"), ("post", "/ant/v1/access/devices"),
                  ("post", "/ant/v1/access/poll")}
        agent = {("post", "/ant/v1/access/disconnect"), ("post", "/ant/v1/me/group-creations"),
                 ("get", "/ant/v1/me/listener")}
        routes = {(verb, path): op for path, methods in self.part["paths"].items() for verb, op in methods.items()}
        self.assertTrue(public | agent <= routes.keys())
        self.assertEqual(len(routes.keys() - public - agent), 12)
        for route, op in routes.items():
            scheme = "syntheticBearer" if route in agent else "ownerBearer"
            self.assertEqual(op["security"], [] if route in public else [{scheme: []}], route)
            self.assertIs(op.get("x-intranet-only", False), route != ("get", "/ant/v1/access/config"), route)
            headers = [p for p in parameters(self.doc, op) if p["in"] == "header"]
            self.assertEqual(headers, [] if route[0] == "get" else [self.doc["components"]["parameters"]["Key"]])

    def test_no_other_fragment_can_claim_routes_or_waive_authentication(self):
        for part in (self.part, {"paths": {"/ant/v1/me/devices": {"get": {}}}},
                     {"paths": {"/ant/v1/me/new": {"get": {"security": []}}}},
                     {"paths": {"/ant/v1/me/new": {"get": {"security": [{"syntheticBearer": []}, {}]}}}}):
            with self.assertRaises(ValueError):
                add_part(deepcopy(self.base), part, "other.yaml")

    def test_fragment_rejects_extra_verbs_paths_omissions_and_moved_names(self):
        for path, verb in (("/ant/v1/access/config", "post"), ("/ant/v1/access/unlisted", "get"),
                           ("/ant/v1/me/team/{g}", "delete"), ("/ant/v1/me/unlisted", "post")):
            part = deepcopy(self.part)
            part["paths"].setdefault(path, {})[verb] = {"operationId": "extra", "security": []}
            with self.subTest(path=path, verb=verb), self.assertRaises(ValueError):
                add_part(deepcopy(self.base), part, "intranet.yaml")
        for move in (False, True):
            part = deepcopy(self.part)
            login = part["paths"].pop("/ant/v1/access/login")
            if move:
                part["paths"]["/ant/v1/me/login"] = login
            with self.assertRaises(ValueError):
                add_part(deepcopy(self.base), part, "intranet.yaml")
        doc, ops = deepcopy(self.doc), self.ops.copy()
        del doc["paths"]["/ant/v1/access/login"], ops["access_login"]
        with self.assertRaises(ValueError):
            check_public(doc, ops)

    def test_wrong_credential_mode_status_and_error_are_rejected(self):
        poll = self.doc["paths"]["/ant/v1/access/poll"]["post"]["responses"]
        login = self.doc["paths"]["/ant/v1/access/login"]["post"]["responses"]
        for name, change in (
            ("access_config", {"x-intranet-only": True}),
            ("access_decide", {"security": []}),
            ("access_disconnect", {"security": [{"ownerBearer": []}]}),
            ("team", {"security": [{"ownerBearer": []}, {"syntheticBearer": []}]}),
            ("redeem_group_grant", {"security": [{"runtimeBearer": []}]}),
            ("access_poll", {"responses": {"201": poll["200"], "default": poll["default"]}}),
            ("access_login", {"responses": {**login, "409": login["201"]}}),
            ("access_login", {"responses": {"201": login["201"], "default": login["default"]}}),
        ):
            doc = deepcopy(self.doc)
            verb, path = self.ops[name]
            doc["paths"][path][verb].update(change)
            with self.subTest(operation=name), self.assertRaises(ValueError):
                check_public(doc, self.ops)

    def test_poll_review_and_delete_cannot_omit_the_key(self):
        for name in ("access_poll", "access_review", "revoke_group_grant"):
            doc = deepcopy(self.doc)
            verb, path = self.ops[name]
            op = doc["paths"][path][verb]
            op["parameters"] = [p for p in parameters(doc, op) if p["in"] == "path"]
            with self.subTest(operation=name), self.assertRaisesRegex(ValueError, "Missing idempotency key"):
                check_document(doc)
