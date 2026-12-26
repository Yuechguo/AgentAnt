"""Hash staged release bytes and keep a candidate-scoped, append-only evidence chain."""

from hashlib import sha256
import os
import stat

from .common import (choice, code, digest, fields, number, read, regular, require, rows,
                     sha, unique, version, write_new)
from .evidence import validate


PLATFORMS = {
    "x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu", "aarch64-apple-darwin",
    "x86_64-apple-darwin", "x86_64-pc-windows-msvc",
}
PACKAGES = {
    "proxy", "worker", "proxy.oci", "worker.oci", "console.tar", "migrations.tar",
    "contracts.tar", "Cargo.lock", "pnpm-lock.yaml", "config", "limits",
}


def inventory(build):
    fields(build, "origin profile commit version api server targets config_rev policy_rev "
           "migration workbench memory upstream provenance_sha256 packages")
    choice(build["origin"], ("synthetic", "external_record"))
    require(build["profile"] == "release", "release_required")
    code(build["commit"], 40)
    version(build["version"])
    number(build["api"], 1, 1)
    for key in ("config_rev", "policy_rev", "migration"):
        number(build[key], 1)
    sha(build["provenance_sha256"])
    choice(build["server"], PLATFORMS)
    targets = unique(choice(p, PLATFORMS) for p in rows(build["targets"]))
    choice(build["workbench"], ("console", "openagents"))
    choice(build["memory"], ("catalog", "openviking", "tencentdb"))
    upstream = fields(build["upstream"], "agent_ant postgres workbench memory")
    code(upstream["agent_ant"], 40)
    version(upstream["postgres"])
    for component in ("workbench", "memory"):
        pin = upstream[component]
        if type(pin) is str and len(pin) == 40:
            code(pin, 40)
        else:
            version(pin)
    names = PACKAGES | {f"{binary}-{p}" for binary in ("ant", "collector") for p in targets}
    for meta in fields(build["packages"], names).values():
        fields(meta, "commit version api")
        require(meta["commit"] == build["commit"] and version(meta["version"]) == build["version"]
                and number(meta["api"]) == build["api"], "mixed_build")
    return names


def _directory(path):
    require(stat.S_ISDIR(path.lstat().st_mode), "directory_required")
    return path


def calculate(root):
    build = read(_directory(root) / "build.json")
    names = inventory(build)
    folder = _directory(root / "artifacts")
    require({item.name for item in folder.iterdir()} == names, "artifact_inventory_mismatch")
    packages = {}
    for name in sorted(names):
        checksum = sha256()
        with regular(folder / name) as stream:
            before = os.fstat(stream.fileno())
            size = 0
            for block in iter(lambda: stream.read(1024 * 1024), b""):
                size += len(block)
                checksum.update(block)
            after = os.fstat(stream.fileno())
        require(size > 0 and size == before.st_size == after.st_size
                and before.st_mtime_ns == after.st_mtime_ns, "empty_or_changed_artifact")
        packages[name] = {"bytes": size, "sha256": checksum.hexdigest()}
    doc = {"build": build, "artifacts": packages}
    return {**doc, "candidate_sha256": digest(doc)}


def manifest(root):
    doc = calculate(root)
    (root / "runs").mkdir(mode=0o700)
    write_new(root / "manifest.json", doc)
    return doc


def verify(root, expected_head=None):
    doc = calculate(root)
    require(digest(doc) == digest(read(root / "manifest.json")), "candidate_changed")
    head = doc["candidate_sha256"]
    reports = []
    seen = set()
    folder = _directory(root / "runs")
    for index, path in enumerate(sorted(folder.iterdir()), 1):
        require(path.name == f"{index:08d}.json", "chain_gap")
        entry = fields(read(path), "previous report sha256")
        require(entry["previous"] == head and entry["sha256"] == digest({
            "previous": head, "report": entry["report"],
        }), "chain_changed")
        report = entry["report"]
        validate(report, doc)
        _register(report, seen)
        head = entry["sha256"]
        reports.append(report)
    if expected_head is not None:
        require(head == sha(expected_head), "chain_head_mismatch")
    return doc, reports, head


def _register(report, seen):
    references = [report["run_id"], report["evidence_id"], report["evidence_sha256"]]
    references.extend(a["approval_sha256"] for a in report["signoffs"].values())
    for ref in references:
        require(ref not in seen, "reused_run_or_evidence")
        seen.add(ref)


def collect(root, report, expected_head=None):
    doc, reports, previous = verify(root, expected_head)
    require(expected_head is not None or doc["build"]["origin"] == "synthetic", "prior_head_required")
    validate(report, doc)
    seen = set()
    for archived in reports:
        _register(archived, seen)
    _register(report, seen)
    entry = {"previous": previous, "report": report}
    head = digest(entry)
    # O_EXCL fences competing appenders. Never resume past a partial write.
    write_new(root / "runs" / f"{len(reports) + 1:08d}.json", {**entry, "sha256": head})
    return head
