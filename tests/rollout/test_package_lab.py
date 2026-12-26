"""No build, network or PG required to check the lab archive boundary."""

import hashlib
import json
from pathlib import Path
import tarfile
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from ops.package_lab import BINARIES, CONSOLE, FIXTURES, GRANTS, package


class Package(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.release = self.root / "target/release"
        self.add("Cargo.toml", '[workspace.package]\nversion="0.1.0"')
        self.add("docs/ready/versions.lock", '[lab]\nmigration="0016_answer_evidence"')
        for name in ("deploy/run_lab.py", "deploy/lab.md", *FIXTURES):
            self.add(name)
        for name in GRANTS:
            self.add(f"tests/lab/grants/{name}.sql")
        for name in BINARIES:
            self.add(f"target/release/{name}", "\x7fELF-example").chmod(0o700)
        self.add(f"{CONSOLE}/index.html", 'src="/console/assets/index-1.js" href="/console/assets/index-2.css"')
        self.add(f"{CONSOLE}/assets/index-1.js")
        self.add(f"{CONSOLE}/assets/index-2.css")

    def add(self, filename, data="test"):
        path = self.root / filename
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(data, encoding="utf-8")
        return path

    def test_repeatable_allowlist_without_home_or_build_metadata(self):
        for extra in (".env", "local/proofs", "target/release/unrelated", f"{CONSOLE}/assets/old.js"):
            self.add(extra, "synthetic-private")
        with patch("ops.package_lab.platform.machine", return_value="x86_64"):
            output, sha = package(self.root, self.release)
            self.assertEqual((output, sha), package(self.root, self.release))
        self.assertEqual(output.name, f"agentant-lab-0.1.0-linux-x86_64-{sha[:16]}.tar.gz")
        self.assertEqual(sha, hashlib.sha256(output.read_bytes()).hexdigest())
        with tarfile.open(output) as archive:
            manifest = json.load(archive.extractfile("agentant-lab/lab-manifest.json"))
            self.assertTrue(manifest["synthetic_only"])
            self.assertTrue(manifest["files"]["bin/agentant"]["executable"])
            self.assertEqual(len(archive.getnames()), len(manifest["files"]) + 1)
            for item in archive:
                self.assertTrue(item.isfile() and item.name.startswith("agentant-lab/"))
                self.assertEqual((item.mtime, item.uname, item.gname), (0, "", ""))
                self.assertNotIn(b"synthetic-private", archive.extractfile(item).read())

    def test_links_and_unreviewed_grants_stop_packaging(self):
        file = self.add("tests/lab/grants/extra.sql")
        with self.assertRaisesRegex(ValueError, "grant inventory"):
            package(self.root, self.release)
        file.unlink()
        asset = self.root / CONSOLE / "assets/index-1.js"
        asset.unlink()
        asset.symlink_to(self.add("local/note"))
        with self.assertRaisesRegex(ValueError, "linked"):
            package(self.root, self.release)
        self.assertFalse(list((self.root / "artifacts").iterdir()))
