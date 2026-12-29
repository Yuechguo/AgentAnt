"""No build, network or PG required to check the lab archive boundary."""

import hashlib
import json
from pathlib import Path
import tarfile
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from ops.package_client import CONSOLE, SKILLS, publish
from ops.package_lab import BINARIES, FIXTURES, GRANTS, package


class Package(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.enterContext(patch("ops.package_client.platform.machine", return_value="x86_64"))
        self.release = self.root / "target/release"
        self.add("Cargo.toml", '[workspace.package]\nversion="0.1.0"')
        self.add("docs/ready/versions.lock", '[lab]\nmigration="0025_signed_mail"')
        for name in ("deploy/run_lab.py", "deploy/lab.md", *FIXTURES):
            self.add(name)
        for name in GRANTS:
            self.add(f"db/grants/{name}.sql")
        for name in BINARIES:
            self.add(f"target/release/{name}", "\x7fELF-example").chmod(0o700)
        for name in SKILLS:
            self.add(f"skills/{name}/SKILL.md", name)
        self.add("target/release/agentant", "\x7fELF\x02\x01" + "\0" * 12 + ">\0" + "\n".join(SKILLS))
        self.add(f"{CONSOLE}/assets/modulepreload-polyfill-1.js")
        for page, name in (("index.html", "index"), ("install/index.html", "install")):
            self.add(f"{CONSOLE}/{page}", f'src="/console/assets/{name}-1.js" '
                     f'href="/console/assets/{name}-2.css" href="/console/assets/modulepreload-polyfill-1.js"')
            self.add(f"{CONSOLE}/assets/{name}-1.js")
            self.add(f"{CONSOLE}/assets/{name}-2.css")
        publish(self.root, self.release)

    def add(self, filename, data="test"):
        path = self.root / filename
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(data, encoding="utf-8")
        return path

    def test_repeatable_allowlist_without_home_or_build_metadata(self):
        for extra in (".env", "local/proofs", "target/release/unrelated", f"{CONSOLE}/assets/old.js",
                      f"{CONSOLE}/install/private", "skills/agentant/other.txt",
                      "skills/agentant-install/SKILL.md", "skills/agentant-collaboration/SKILL.md"):
            self.add(extra, "synthetic-private")
        output, sha = package(self.root, self.release)
        self.assertEqual((output, sha), package(self.root, self.release))
        self.assertEqual(output.name, f"agentant-lab-0.1.0-linux-x86_64-{sha[:16]}.tar.gz")
        self.assertEqual(sha, hashlib.sha256(output.read_bytes()).hexdigest())
        with tarfile.open(output) as archive:
            manifest = json.load(archive.extractfile("agentant-lab/lab-manifest.json"))
            self.assertTrue(manifest["synthetic_only"])
            self.assertEqual(manifest["migration"], "0025_signed_mail")
            for name in ("0001_access", "0017_notifications", "0018_registry",
                         "0019_workflows", "0020_federation", "0021_team_portal", "0022_intranet",
                         "0024_group_key", "0025_signed_mail"):
                self.assertIn(f"db/grants/{name}.sql", manifest["files"])
            for name in ("service", "runtime", "weekly"):
                self.assertIn(f"examples/fde/{name}.json", manifest["files"])
            self.assertTrue(manifest["files"]["bin/agentant"]["executable"])
            download = manifest["files"][f"{CONSOLE}/install/agentant"]
            self.assertEqual(download["sha256"], manifest["files"]["bin/agentant"]["sha256"])
            self.assertFalse(download["executable"])
            self.assertEqual([p for p in manifest["files"] if "/install/skills/" in p],
                             [f"{CONSOLE}/install/skills/agentant/SKILL.md"])
            self.assertEqual(len(archive.getnames()), len(manifest["files"]) + 1)
            for item in archive:
                self.assertTrue(item.isfile() and item.name.startswith("agentant-lab/"))
                self.assertEqual((item.mtime, item.uname, item.gname), (0, "", ""))
                self.assertNotIn(b"synthetic-private", archive.extractfile(item).read())

    def test_shared_access_mode_is_packed_once_and_must_match_both_pages(self):
        shared = "accessMode-a1.js"
        self.add(f"{CONSOLE}/assets/{shared}")
        for page in ("index.html", "install/index.html"):
            path = self.root / CONSOLE / page
            path.write_text(path.read_text().replace("modulepreload-polyfill-1.js", shared))
        archive, _ = package(self.root, self.release)
        with tarfile.open(archive) as bundle:
            self.assertEqual(bundle.getnames().count(f"agentant-lab/{CONSOLE}/assets/{shared}"), 1)
        index = self.root / CONSOLE / "install/index.html"
        original = index.read_text()
        for unexpected in ("accessMode-other.js", "private-a1.js", "../accessMode-a1.js"):
            index.write_text(original.replace(shared, unexpected))
            with self.assertRaisesRegex(ValueError, "Unexpected console assets"):
                package(self.root, self.release)

    def test_mixed_client_or_stale_skill_is_not_distributed(self):
        self.add(f"{CONSOLE}/install/agentant", "a different build")
        with self.assertRaisesRegex(ValueError, "Mixed build"):
            package(self.root, self.release)
        self.add("skills/agentant/SKILL.md", "updated instructions")
        with self.assertRaisesRegex(ValueError, "Rebuild the CLI"):
            publish(self.root, self.release)

    def test_links_and_unreviewed_grants_stop_packaging(self):
        file = self.add("db/grants/extra.sql")
        with self.assertRaisesRegex(ValueError, "grant inventory"):
            package(self.root, self.release)
        file.unlink()
        asset = self.root / CONSOLE / "assets/index-1.js"
        asset.unlink()
        asset.symlink_to(self.add("local/note"))
        with self.assertRaisesRegex(ValueError, "linked"):
            package(self.root, self.release)
        self.assertFalse(list((self.root / "artifacts").iterdir()))
