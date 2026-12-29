"""Offline group-key protocol tests, including mutations of the exported contract."""

from base64 import b64encode, urlsafe_b64encode
from copy import deepcopy
import unittest

from tests.contracts.check import (
    CONTRACTS, add_part, add_signed_mail, check_group_key, check_public, check_signed_mail,
    component, json_wire, load_yaml, parameters, sample, spec, validator,
)


class GroupKeyContract(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.base = load_yaml(CONTRACTS / "ant.openapi.yaml")
        cls.part = load_yaml(CONTRACTS / "parts/group-key.yaml")
        cls.doc = spec("ant")
        cls.ops = {op["operationId"]: (verb, path)
                   for path, methods in cls.doc["paths"].items() for verb, op in methods.items()}

    def operation(self, doc, name):
        method, path = self.ops[name]
        return doc["paths"][path][method]

    def test_only_the_opted_in_intranet_extends_the_base_features(self):
        caps = self.operation(self.doc, "capabilities")
        self.assertEqual(caps["x-conditional-features"],
                         {"group_key_join": {"mode": "intranet", "when": "AGENTANT_GROUP_KEY_JOIN=1"}})
        default = sample("capabilities")
        self.assertNotIn("group_key_join", default["features"])
        wire = json_wire(self.doc, caps["responses"]["200"])
        self.assertTrue(wire.is_valid(default))
        self.assertTrue(wire.is_valid({**default, "features": [*default["features"], "group_key_join"]}))
        self.assertEqual(self.doc["security"], self.base["security"])
        for mode in ("local", "enterprise"):
            doc = deepcopy(self.doc)
            self.operation(doc, "capabilities")["x-conditional-features"]["group_key_join"]["mode"] = mode
            with self.subTest(mode=mode), self.assertRaises(ValueError):
                check_public(doc, self.ops)

    def test_only_the_exact_fragment_can_supply_the_nine_new_operations(self):
        ops = [op for methods in self.part["paths"].values() for op in methods.values()]
        self.assertEqual(len(ops), 9)
        for op in ops:
            self.assertIs(op["x-intranet-only"], True)
            self.assertEqual(op["x-required-feature"], "group_key_join")
        self.assertEqual([op["operationId"] for op in ops if op["security"] == []], ["access_groups"])
        with self.assertRaises(ValueError):
            add_part(deepcopy(self.base), self.part, "other.yaml")
        for path, verb in (("/ant/v1/access/groups", "post"), ("/ant/v1/access/participant", "delete"),
                           ("/ant/v1/groups/{g}/roster", "get"), ("/ant/v1/me/unlisted", "get")):
            part = deepcopy(self.part)
            part["paths"].setdefault(path, {})[verb] = {"operationId": "other", "security": []}
            with self.subTest(path=path), self.assertRaises(ValueError):
                add_part(deepcopy(self.base), part, "group-key.yaml")
        doc = deepcopy(self.doc)
        del doc["paths"]["/ant/v1/access/groups"]
        with self.assertRaises(ValueError):
            check_public(doc, {k: v for k, v in self.ops.items() if k != "access_groups"})

    def test_signature_allowlist_is_exact_and_does_not_move_bearer_permissions(self):
        signed = {name for name in self.ops if {"groupSignature": []} in self.operation(self.doc, name).get("security", [])}
        temporary = {"access_join", "access_participant", "leave_participant"}
        self.assertEqual(signed, temporary | {"roster", "send_message", "inbox", "inbox_offset", "events",
                                             "list_threads", "thread_messages", "message_receipts",
                                             "delivery_receipt", "resolve"})
        for name in signed:
            auth = self.operation(self.doc, name)["security"]
            bearer = [] if name in temporary else [{"syntheticBearer": []}]
            if name == "resolve":
                bearer.insert(0, {"ownerBearer": []})
            self.assertEqual(auth, [*bearer, {"groupSignature": []}])
        for name in ("join", "claim_item", "groups", "members", "mail_lease", "mail_question", "mail_process",
                     "get_access_policy", "rotate_group_key", "remove_participant"):
            doc = deepcopy(self.doc)
            self.operation(doc, name)["security"] = [{"syntheticBearer": []}, {"groupSignature": []}]
            with self.subTest(operation=name), self.assertRaises(ValueError):
                check_public(doc, self.ops)
        base = deepcopy(self.base)
        base["x-signed-mail"]["claim_item"] = base["x-signed-mail"]["send_message"]
        with self.assertRaises(ValueError):
            add_signed_mail(base)

    def test_mixed_credentials_wrong_success_or_unsafe_replay_fail_validation(self):
        for name, changes in (
            ("access_groups", {"x-required-feature": "identity"}),
            ("access_groups", {"x-forbidden-headers": []}),
            ("access_join", {"x-intranet-only": False}),
            ("access_join", {"security": [{"groupSignature": [], "syntheticBearer": []}]}),
            ("access_participant", {"security": []}),
            ("leave_participant", {"requestBody": self.operation(self.doc, "access_join")["requestBody"]}),
            ("roster", {"security": [{"ownerBearer": []}, {"groupSignature": []}]}),
            ("resolve", {"x-signed-request-schema": {"$ref": "#/components/schemas/Operation"}}),
            ("send_message", {"x-intranet-only": True}),
        ):
            doc = deepcopy(self.doc)
            self.operation(doc, name).update(changes)
            with self.subTest(name=name, field=next(iter(changes))), self.assertRaises(ValueError):
                check_public(doc, self.ops)
        for change in ("cache", "replay", "status", "error"):
            doc = deepcopy(self.doc)
            responses = self.operation(doc, "rotate_group_key")["responses"]
            if change == "cache":
                del responses["201"]["headers"]
            elif change == "replay":
                responses["201"]["x-replay-schema"] = {"$ref": "#/components/schemas/AccessPolicyResult"}
            elif change == "status":
                responses["200"] = responses.pop("201")
            else:
                responses["412"] = responses["201"]
            with self.subTest(change=change), self.assertRaises(ValueError):
                check_public(doc, self.ops)

    def test_header_presence_signed_only_vs_optional_and_directory_queries(self):
        for name, field, changes in (
            ("access_join", "AgentAnt-Public-Key", {"required": False}),
            ("access_join", "Content-Digest", None),
            ("access_participant", "Signature", None),
            ("leave_participant", "Idempotency-Key", None),
            ("roster", "Signature-Input", {"required": True}),
            ("events", "Last-Event-ID", None),
            ("inbox", "Signature", {"x-required-for": "syntheticBearer"}),
            ("inbox", "task_id", {"x-forbidden-for": "ownerBearer"}),
            ("inbox_offset", "Content-Digest", None),
            ("delivery_receipt", "Content-Digest", {"schema": {"type": "string"}}),
            ("set_access_policy", "If-Match", {"required": False}),
            ("rotate_group_key", "If-Match", None),
            ("remove_participant", "If-Match", {"required": None}),
            ("remove_participant", "id", {"schema": {"$ref": "#/components/schemas/Identifier"}}),
            ("send_message", "If-Match", {"required": True}),
            ("send_message", "If-Match", {"x-required-when": "never"}),
            ("access_groups", "limit", {"required": True}),
            ("access_groups", "after", {"name": "group_key"}),
        ):
            doc = deepcopy(self.doc)
            op = self.operation(doc, name)
            params = parameters(doc, op)
            op["parameters"] = [p if p["name"] != field else {**p, **(changes or {})}
                                for p in params if p["name"] != field or changes]
            with self.subTest(name=name, field=field, changes=changes), self.assertRaises(ValueError):
                check_public(doc, self.ops)

    def test_quoted_versions_are_not_interchangeable(self):
        def match(name):
            param, = (p for p in parameters(self.doc, self.operation(self.doc, name)) if p["name"] == "If-Match")
            return validator(self.doc, param["schema"])

        roster, policy = match("send_message"), match("set_access_policy")
        version = "0123456789abcdef" * 4
        self.assertTrue(roster.is_valid(f'"{version}"'))
        self.assertTrue(policy.is_valid('"0"'))
        self.assertTrue(policy.is_valid('"17"'))
        self.assertTrue(policy.is_valid(f'"{2**63 - 1}"'))
        self.assertFalse(policy.is_valid(f'"{2**63}"'))
        self.assertFalse(policy.is_valid(f'"{version}"'))
        self.assertFalse(roster.is_valid('"17"'))
        for invalid in ("*", version, "17", '"01"', '"-1"', 'W/"17"', '"17", "18"', f'"{version.upper()}"'):
            self.assertFalse(roster.is_valid(invalid) or policy.is_valid(invalid))

    def test_signing_material_and_join_values_have_distinct_encodings(self):
        raw = bytes(range(224, 256))
        standard = b64encode(raw).decode()
        private = urlsafe_b64encode(raw).decode().rstrip("=")
        values = {"SigningKey": standard, "PrivateGroupKey": private, "PublicGroupKey": "pub:pilot:7",
                  "Signature": f"sig1=:{b64encode(raw * 2).decode()}:",
                  "ContentDigest": f"sha-256=:{standard}:"}
        for schema in values:
            wire = component(self.doc, schema)
            for kind, value in values.items():
                with self.subTest(schema=schema, kind=kind):
                    self.assertEqual(wire.is_valid(value), schema == kind)
                    self.assertFalse(wire.is_valid(value + "\n"))
        self.assertFalse(component(self.doc, "PrivateGroupKey").is_valid(private[:-1] + "B"))
        self.assertFalse(component(self.doc, "SigningKey").is_valid(standard[:-2] + "B="))

    def test_wire_samples_reject_private_disclosures_even_in_nested_objects(self):
        check_group_key(self.doc)
        for schema, field in (("GroupCard", "participants"), ("Participant", "private_key"),
                              ("TemporaryMember", "group_key"), ("AccessPolicyFields", "group_key"),
                              ("SetAccessPolicy", "version"), ("GroupKeyJoin", "expires_at")):
            doc = deepcopy(self.doc)
            doc["components"]["schemas"][schema]["properties"][field] = {}
            with self.subTest(schema=schema, field=field), self.assertRaises(ValueError):
                check_group_key(doc)

    def test_signed_mail_cannot_gain_task_or_management_access_through_a_schema_change(self):
        check_signed_mail(self.doc)
        for name, original in (("SignedSendMessage", "SendMessage"), ("SignedMailOperation", "Operation"),
                               ("SignatureInput", "Identifier"), ("Signature", "Identifier")):
            doc = deepcopy(self.doc)
            doc["components"]["schemas"][name] = {"$ref": "#/components/schemas/" + original}
            with self.subTest(schema=name), self.assertRaises(ValueError):
                check_signed_mail(doc)

    def test_signature_profile_requires_order_lifetime_and_no_mixed_credentials(self):
        for field, invalid in (("name", "Authorization"), ("x-intranet-only", False),
                               ("x-forbidden-headers", ["Cookie"]), ("x-lifetime-seconds", 61),
                               ("x-covered-components", ["@method", "@target-uri", "agentant-public-key"])):
            doc = deepcopy(self.doc)
            doc["components"]["securitySchemes"]["groupSignature"][field] = invalid
            with self.subTest(field=field), self.assertRaises(ValueError):
                check_public(doc, self.ops)
        nonce, keyid = "1" * 32, "a" * 64
        value = ('sig1=("@method" "@target-uri" "agentant-public-key" "last-event-id");created=101;expires=161;'
                 f'nonce="{nonce}";keyid="{keyid}";alg="ed25519"')
        field = component(self.doc, "SignatureInput")
        self.assertTrue(field.is_valid(value))
        for bad in (value.replace("161", "162"), value + "\n", value + ", " + value,
                    value.replace("last-event-id", "authorization"), value.replace("1" * 32, "1" * 31)):
            self.assertFalse(field.is_valid(bad))
