"""Disposable Git sources. Running this file prints the methods manifest."""

import json
import os
import subprocess
from contextlib import contextmanager
from pathlib import Path
from tempfile import TemporaryDirectory


@contextmanager
def _repository(name):
    with TemporaryDirectory(prefix=f"synthetic-{name}-") as directory:
        root = Path(directory)
        # Do not inherit a caller's repository, index, config, signing or hook settings.
        env = {
            "PATH": os.environ.get("PATH", os.defpath), "LC_ALL": "C", "HOME": directory,
            "GIT_DIR": str(root / ".git"), "GIT_WORK_TREE": directory,
            "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
            "GIT_ATTR_NOSYSTEM": "1",
            "GIT_AUTHOR_NAME": "Synthetic Owner", "GIT_COMMITTER_NAME": "Synthetic Owner",
            "GIT_AUTHOR_EMAIL": "fixture@example.invalid",
            "GIT_COMMITTER_EMAIL": "fixture@example.invalid",
        }

        def git(*args):
            return subprocess.check_output(
                ["git", *args], cwd=root, env=env, text=True, encoding="utf-8"
            ).strip()

        git("init", "-q", "--template=", "--initial-branch=main", "--object-format=sha1")
        yield root, git, env


TRIAGE_FILE = "armory/pd/core-12.md"
TRIAGE_BODY = b"Internal fixture core-12: compare warm-up and steady-state windows before drawing conclusions.\n"


@contextmanager
def triage():
    """The only approved internal input, plus an unrelated method outside its grant."""
    with _repository("triage-internal") as (root, git, env):
        path = root / TRIAGE_FILE
        path.parent.mkdir(parents=True)
        path.write_bytes(TRIAGE_BODY)
        path.with_name("window.md").write_text("Synthetic unrelated method.\n", encoding="utf-8")
        env["GIT_AUTHOR_DATE"] = env["GIT_COMMITTER_DATE"] = "2026-12-24T08:00:00Z"
        git("add", "--all")
        git("commit", "-qm", "synthetic internal case")
        yield root, git("rev-parse", "HEAD")


@contextmanager
def git_methods():
    """Yield (repository path, revision manifest); never accept an existing repository."""
    with _repository("git-methods") as (root, git, env):
        history = {}

        def record(stage, path):
            timestamp = f"2026-12-24T08:0{len(history)}:00Z"
            env["GIT_AUTHOR_DATE"] = env["GIT_COMMITTER_DATE"] = timestamp
            git("add", "--all")
            git("commit", "-qm", stage)
            name = path.relative_to(root).as_posix()
            changes = git("diff-tree", "--root", "--no-commit-id", "-r", "-M", "--name-status", "HEAD")
            change = next(line[0] for line in changes.splitlines() if line.endswith("\t" + name))
            snippet = None
            if change != "D":
                lines = git("show", "HEAD:" + name).splitlines()
                snippet = next(line for line in lines if line.startswith("Rule:"))
            history[stage] = {
                "commit": git("rev-parse", "HEAD"), "change": change,
                "path": name, "snippet": snippet,
            }

        initial = root / "armory/pd/window.md"
        skill = root / "skills/window/SKILL.md"
        files = {
            initial: (
                "# Synthetic routing check\n"
                "Symptom: hit ratio rises but latency appears flat.\n"
                "Prerequisite: locate both run summaries.\n"
                "Rule: Align the measurement windows.\n"
                "Verification: check start and end offsets against each run.\n"
                "Counterexample: see negative.md. Recheck after workload changes.\n"
            ),
            initial.with_name("negative.md"): "Warm-up vs steady state cannot establish improvement.\n",
            skill: (
                "---\nname: window\ndescription: Read summary windows only.\nallowed-tools: []\n---\n"
                "Compare the supplied metadata. Do not execute commands or modify files.\n"
            ),
            root / "private/unlisted.md": "Synthetic out-of-scope draft.\n",
        }
        for path, content in files.items():
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content, encoding="utf-8")
        skill.chmod(0o444)
        record("initial", initial)

        revised = initial.rename(initial.with_name("alignment.md"))
        updated = files[initial].replace("windows.", "windows and verify identical request sets.")
        revised.write_text(updated, encoding="utf-8")
        record("revised", revised)
        revised.unlink()
        record("deleted", revised)
        yield root, history


if __name__ == "__main__":
    with git_methods() as (_, manifest):
        print(json.dumps(manifest, indent=2))
