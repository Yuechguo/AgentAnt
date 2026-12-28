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
        self.home = Path(self.enterContext(TemporaryDirectory(dir="/tmp"))).resolve()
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
        text = (ROOT / "skills/agentant-install/SKILL.md").read_text()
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

    def test_one_cli_and_exactly_three_bundled_skills_per_selected_runtime(self):
        skills = {"agentant-install", "agentant", "agentant-collaboration"}
        for runtime, folder in (("cursor", ".cursor/skills"), ("claude", ".claude/skills"),
                                ("codex", ".agents/skills"), ("portable", ".local/share/agentant/skills")):
            info = self.install(runtime)
            self.assertEqual(info["files_written"], 4 if runtime == "cursor" else 3)
            self.assertEqual(info["skill_root"], f"~/{folder}")
            self.assertEqual(set(info["skills"]), skills)
            self.assertEqual({p.name for p in (self.home / folder).iterdir()}, skills)
            for name in skills:
                path = self.home / folder / name / "SKILL.md"
                self.assertEqual(path.stat().st_mode & 0o777, 0o600)
                self.assertEqual(path.read_bytes(), (ROOT / "skills" / name / "SKILL.md").read_bytes())
                _, header, body = path.read_text().split("---", 2)
                meta = yaml.safe_load(header)
                self.assertEqual(meta["name"], name)
                self.assertTrue(meta["description"] and body.strip())
                if name == "agentant-install":
                    self.assertIs(meta["disable-model-invocation"], True)
            self.assertEqual(self.exe.stat().st_mode & 0o777, 0o700)
            before = self.exe.stat().st_ino
            again = self.install(runtime, program=self.exe)
            self.assertEqual((again["status"], again["files_written"]), ("already_installed", 0))
            self.assertEqual(before, self.exe.stat().st_ino)
        self.assertEqual(self.exe.read_bytes(), (BIN / "agentant").read_bytes())
        self.assertFalse((self.home / ".bashrc").exists())

    def test_no_partial_write_on_conflict_or_link(self):
        skill = self.home / ".cursor/skills/agentant-collaboration/SKILL.md"
        skill.parent.mkdir(parents=True)
        skill.write_text("my own skill")
        self.assertEqual(self.install("cursor", status=4)["code"], "install_conflict")
        self.assertFalse(self.exe.exists())
        self.assertFalse((skill.parent.parent / "agentant-install").exists())
        self.assertEqual(skill.read_text(), "my own skill")
        (self.home / ".claude").symlink_to(self.home / ".cursor")
        self.install("claude", status=4)
        self.exe.parent.mkdir(parents=True)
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
