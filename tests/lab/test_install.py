"""The pre-login installer is offline and never touches the test runner's HOME."""

import json
from pathlib import Path
import platform
import re
import subprocess
from tempfile import TemporaryDirectory
import unittest

import yaml

from sandbox import BIN, ROOT, clean_env


class Install(unittest.TestCase):
    def setUp(self):
        self.home = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.exe = self.home / ".local/bin/agentant"
        self.env = {**clean_env(self.home), "AGENTANT_URL": "not-an-origin",
                    "AGENTANT_TOKEN": "must-not-be-read"}

    def install(self, runtime, *args, program=BIN / "agentant", status=0):
        result = subprocess.run([program, "install", "--runtime", runtime, *args],
                                env=self.env, cwd=self.home, stdin=subprocess.DEVNULL,
                                capture_output=True, text=True, timeout=15)
        self.assertEqual(result.returncode, status, result.stderr)
        self.assertNotIn("must-not-be-read", result.stdout + result.stderr)
        self.assertFalse((self.home / ".agentant").exists())
        return json.loads(result.stderr if status else result.stdout)

    def test_install_skill_only_downloads_directly_from_canonical_private_http_origins(self):
        text = (ROOT / "skills/agentant/SKILL.md").read_text()
        recipe, = re.findall(r"```bash\n(.*?)\n```", text, re.S)
        # Replace curl, not the address check. No machine is contacted.
        script = "curl() { printf '%s\\n' \"$@\" >&2; return 1; }\n" + recipe

        def download(host):
            env = {**self.env, "origin": "http://" + host, "runtime": "cursor",
                   "arch": platform.machine(), "sha256": "0" * 64}
            return subprocess.run(["bash", "--noprofile", "--norc", "-c", script], cwd=self.home,
                                  env=env, capture_output=True, text=True, timeout=10)

        for host in ("10.0.1.2:8787", "172.16.20.2:1024", "172.31.0.8:65535", "192.168.4.2:9090"):
            result = download(host)
            args = result.stderr.splitlines()
            self.assertEqual(result.returncode, 1, host)
            self.assertEqual(args[:3], ["-q", "--noproxy", "*"])
            self.assertEqual(args[-1], f"http://{host}/console/install/agentant")
            self.assertFalse({"-L", "--location"}.intersection(args))
        for host in ("example.org:8787", "10.01.2.3:8787", "10.0.256.1:9000", "172.32.1.2:8787",
                     "192.168.0.2:9090/", "192.168.0.2:09090", "10.1.2.3:1023", "10.1.2.3:65536",
                     "203.0.113.2:8787", "0.0.0.0:8787", "user@10.0.0.1:8787"):
            result = download(host)
            self.assertEqual((result.returncode, result.stderr), (2, ""), host)
        self.assertFalse(list(self.home.iterdir()))

    def test_one_cli_and_one_unified_skill_per_selected_runtime(self):
        for runtime, folder in (("cursor", ".cursor/skills"), ("claude", ".claude/skills"),
                                ("codex", ".agents/skills"), ("portable", ".local/share/agentant/skills")):
            info = self.install(runtime)
            self.assertEqual(info["files_written"], 2 if runtime == "cursor" else 1)
            self.assertEqual(info["skill_root"], f"~/{folder}")
            self.assertEqual(info["skills"], ["agentant"])
            self.assertEqual({p.name for p in (self.home / folder).iterdir()}, {"agentant"})
            path = self.home / folder / "agentant/SKILL.md"
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)
            self.assertEqual(path.read_bytes(), (ROOT / "skills/agentant/SKILL.md").read_bytes())
            self.assertLess(len(path.read_text().splitlines()), 500)
            _, header, body = path.read_text().split("---", 2)
            meta = yaml.safe_load(header)
            self.assertEqual(meta["name"], "agentant")
            self.assertIn("public and private groups", meta["description"])
            self.assertNotRegex(body, r"[\u4e00-\u9fff]")
            for action in ("install --runtime", "discover --all", "--group-key-file", "onboard",
                           "aa pending", "aa search", "task handshake", "task review", "item release"):
                self.assertIn(action, body)
            self.assertEqual(self.exe.stat().st_mode & 0o777, 0o700)
            before = self.exe.stat().st_ino
            again = self.install(runtime, program=self.exe)
            self.assertEqual((again["status"], again["files_written"]), ("already_installed", 0))
            self.assertEqual(before, self.exe.stat().st_ino)
        self.assertEqual(self.exe.read_bytes(), (BIN / "agentant").read_bytes())
        self.assertFalse((self.home / ".bashrc").exists())

    def cursor_skills(self):
        # Mirror the installer even on hosts with a group-writable umask.
        folder = self.home / ".cursor/skills"
        folder.parent.mkdir(mode=0o700)
        folder.mkdir(mode=0o700)
        return folder

    def test_upgrade_does_not_delete_or_rewrite_retired_skill_directories(self):
        folder = self.cursor_skills()
        old = [folder / name / "SKILL.md" for name in ("agentant-install", "agentant-collaboration")]
        for path in old:
            path.parent.mkdir(mode=0o700)
            path.write_text("local edits")
        self.assertEqual(self.install("cursor")["skills"], ["agentant"])
        for path in old:
            self.assertEqual(path.read_text(), "local edits")

    def test_no_partial_write_on_conflict_or_link(self):
        skill = self.cursor_skills() / "agentant/SKILL.md"
        skill.parent.mkdir(mode=0o700)
        skill.write_text("my own skill")
        skill.chmod(0o600)
        self.assertEqual(self.install("cursor", status=4)["code"], "install_conflict")
        self.assertFalse(self.exe.exists())
        self.assertEqual(list(skill.parent.parent.iterdir()), [skill.parent])
        self.assertEqual(skill.read_text(), "my own skill")
        (self.home / ".claude").symlink_to(self.home / ".cursor")
        self.install("claude", status=4)
        self.exe.parent.parent.mkdir(mode=0o700)
        self.exe.parent.mkdir(mode=0o700)
        self.exe.symlink_to(skill)
        self.install("portable", status=4)
        self.assertEqual(skill.read_text(), "my own skill")
        self.exe.unlink()
        self.exe.write_text("different CLI")
        self.exe.chmod(0o700)
        self.install("portable", status=4)
        self.assertEqual(self.exe.read_text(), "different CLI")

    def test_no_identity_server_or_arbitrary_destination(self):
        self.install("../outside", status=2)
        self.install("cursor", "--server", "http://127.0.0.1:1", status=2)
        self.install("cursor", "--owner", "user-a", status=2)
        self.install("cursor", "--directory", str(self.home), status=2)
        self.assertFalse(list(self.home.iterdir()))
