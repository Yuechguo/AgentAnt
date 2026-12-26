import json
import os
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from git_methods import TRIAGE_FILE, git_methods
from oracle import EXPECTED, FIXTURES, SCENARIO, RestrictedBackend, Run


class SourceTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        path = FIXTURES.parents[1] / "docs/ready/sources.yaml"
        cls.registry = json.loads(path.read_text(encoding="utf-8"))
        cls.sources = {s["source_id"]: s for s in cls.registry["sources"]}

    def test_fixture_only_permissions(self):
        self.assertTrue(self.registry["synthetic_only"] and SCENARIO["synthetic_only"])
        self.assertEqual(self.registry["allowed_destinations"], [])
        self.assertEqual(set(self.sources), {"git-methods", "svc-results", "triage-internal"})
        for name, source in self.sources.items():
            self.assertEqual(source["owner"], SCENARIO["synthetic_grants"][name]["owner"])
            self.assertEqual(source["approval_ref"], f"tests/fixtures/scenario.yaml#/synthetic_grants/{name}")
            self.assertFalse(source["permissions"]["model"] or source["permissions"]["export"])

    def test_internal_case_is_not_an_ordinary_method_or_a_support_grant(self):
        case = self.sources["triage-internal"]
        self.assertEqual(case["include"], [TRIAGE_FILE])
        self.assertIn(TRIAGE_FILE, self.sources["git-methods"]["exclude"])
        self.assertEqual(case["publish_to"], {"group": "triage-core", "agents": ["case-owner"]})
        self.assertFalse(case["permissions"]["share_with_audience"])

    def test_approved_summaries_only(self):
        source = self.sources["svc-results"]
        self.assertEqual(source["authorization"], "approved_snapshot")
        self.assertFalse(source["raw_file_transfer"])
        grant = SCENARIO["synthetic_grants"]["svc-results"]
        self.assertEqual(source["include"], list(grant["sha256"]))
        self.assertEqual(source["snapshot"], grant["snapshot"])
        run = Run()
        backend = RestrictedBackend(run)
        reports = backend.read("cache-b", "ev-12@r5")
        run.check("cache-b", "reference", reports)
        windows = []
        for report in reports:
            self.assertEqual(set(report), set(source["allowed_fields"]))
            self.assertIn("denominator unverified", report["limitations"])
            windows.append([report["window"]["start_s"], report["window"]["end_s"]])
        self.assertEqual(windows, EXPECTED["site"]["windows_s"])
        self.assertFalse(EXPECTED["site"]["same_request_set_proven"])
        self.assertFalse(EXPECTED["site"]["performance_improvement_supported"])
        with patch.object(Path, "read_bytes", return_value=b"{damaged"):
            with self.assertRaisesRegex(ValueError, "Unapproved"):
                backend.read("route-a", "ev-12@r5")

    def test_disposable_git_history_is_pinned_and_isolated(self):
        source = self.sources["git-methods"]
        self.assertEqual(source["authorization"], "inherit")
        with TemporaryDirectory() as guard, patch.dict(os.environ, {
            "GIT_DIR": guard + "/unused", "GIT_WORK_TREE": guard, "GIT_INDEX_FILE": guard + "/index"
        }):
            for _ in range(2):
                with git_methods() as (repo, history):
                    self.assertEqual(history, EXPECTED["git"])
                    self.assertFalse((repo / history["initial"]["path"]).exists())
                    self.assertFalse((repo / history["revised"]["path"]).exists())
                    self.assertTrue((repo / "armory/pd/negative.md").is_file())
                    skill = repo / "skills/window/SKILL.md"
                    self.assertEqual(skill.stat().st_mode & 0o333, 0)
                    self.assertIn("allowed-tools: []", skill.read_text(encoding="utf-8"))
                    unlisted = repo / "private/unlisted.md"
                    self.assertTrue(unlisted.is_file())
                    self.assertFalse(any(unlisted.match(glob) for glob in source["include"]))
                self.assertFalse(repo.exists())
            self.assertEqual(list(Path(guard).iterdir()), [])
