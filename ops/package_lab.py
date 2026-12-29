"""Package only explicit, synthetic Linux lab inputs, never a release approval."""

import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import re
import tarfile
import tempfile
import tomllib

from ops.package_client import CONSOLE, ROOT, client_files, platform_version, read


BINARIES = ("agentant", "ant-proxy", "ant-worker", "ant-collector", "examples/lab_migrate")
FIXTURES = (
    "tests/__init__.py", "tests/isolation/git_methods.py",
    "tests/lab/sandbox.py", "tests/lab/loopback.py", "tests/lab/model_lab.py", "tests/lab/support_lab.py",
    "tests/lab/seed.sql", "tests/lab/jobs.sql",
    "tests/fixtures/svc-results/full/summary.json", "tests/fixtures/svc-results/steady/summary.json",
    "examples/fde/service.json", "examples/fde/runtime.json", "examples/fde/weekly.json",
)
GRANTS = (
    "0001_access", "0005_flow", "0006_knowledge", "0007_tasks", "0008_receipts",
    "0009_contexts", "0010_experts", "0011_library", "0012_models", "0013_references",
    "0014_limits", "0017_notifications", "0018_registry", "0019_workflows", "0020_federation",
    "0021_team_portal", "0022_intranet", "0024_group_key", "0025_signed_mail",
)


def members(root, release, arch, version):
    yield "run_lab.py", read(root / "deploy/run_lab.py")
    yield "README.md", read(root / "deploy/lab.md")
    for name in BINARIES:
        binary = read(release / name)
        if not binary.startswith(b"\x7fELF") or not os.access(release / name, os.X_OK):
            raise ValueError(f"Not an executable ELF: {name}")
        yield f"bin/{name}", binary
    for name in FIXTURES:
        yield name, read(root / name)
    folder = root / "db/grants"
    if {p.stem for p in folder.glob("*.sql")} != set(GRANTS):
        raise ValueError("Review the SQL grant inventory before bundling")
    for grant in GRANTS:
        file = folder / f"{grant}.sql"
        yield file.relative_to(root).as_posix(), read(file)
    # Vite puts its preload helper in the shared origin check when both
    # entrypoints import it. Only bundle one reviewed, matching shared chunk.
    assets = set()
    shared = None
    for page, prefix in (("index.html", "index"), ("install/index.html", "install")):
        index = read(root / CONSOLE / page)
        yield f"{CONSOLE}/{page}", index
        refs = re.findall(r'(?:src|href)="/console/assets/([^"]+)"', index.decode())
        entries = sorted(name for name in refs if re.fullmatch(rf"{prefix}-[\w-]+\.(js|css)", name))
        preloads = [name for name in refs if re.fullmatch(r"(?:modulepreload-polyfill|accessMode)-[\w-]+\.js", name)]
        if (sorted(Path(name).suffix for name in entries) != [".css", ".js"]
                or len(preloads) > 1 or len(entries) + len(preloads) != len(refs)
                or (shared is not None and shared != preloads)):
            raise ValueError(f"Unexpected console assets for {page}")
        shared = preloads
        assets.update(refs)
    for asset in sorted(assets):
        name = f"{CONSOLE}/assets/{asset}"
        yield name, read(root / name)
    for relative, data in client_files(root, release, arch, version).items():
        name = f"{CONSOLE}/install/{relative}"
        if read(root / name) != data:
            raise ValueError(f"Mixed build in the public CLI kit: {relative}")
        yield name, data


def package(root, release):
    arch, version = platform_version(root)
    migration = tomllib.loads(read(root / "docs/ready/versions.lock").decode())["lab"]["migration"]
    metadata = {"synthetic_only": True, "profile": "release", "version": version,
                "arch": arch, "migration": migration, "files": {}}
    out = root / "artifacts"
    out.mkdir(mode=0o700, exist_ok=True)
    if out.is_symlink():
        raise ValueError("Linked output directory")
    with tempfile.NamedTemporaryFile(dir=out) as tmp:
        with gzip.GzipFile(filename="", fileobj=tmp, mode="wb", mtime=0, compresslevel=6) as gz, \
                tarfile.open(mode="w|", fileobj=gz) as archive:
            def add(name, data, executable=False):
                # No local paths, account names, timestamps or file modes in the tar headers.
                header = tarfile.TarInfo("agentant-lab/" + name)
                header.mode = 0o700 if executable else 0o600
                header.size = len(data)
                archive.addfile(header, io.BytesIO(data))

            for name, data in members(root, release, arch, version):
                executable = name.startswith("bin/")
                metadata["files"][name] = {"sha256": hashlib.sha256(data).hexdigest(), "executable": executable}
                add(name, data, executable)
            add("lab-manifest.json", json.dumps(metadata, sort_keys=True).encode())
        tmp.flush()
        tmp.seek(0)
        sha = hashlib.file_digest(tmp, "sha256").hexdigest()
        output = out / f"agentant-lab-{version}-linux-{arch}-{sha[:16]}.tar.gz"
        try:
            os.link(tmp.name, output)
        except FileExistsError:
            if hashlib.sha256(read(output)).hexdigest() != sha:
                raise ValueError("Refusing to replace a different archive") from None
    return output, sha


if __name__ == "__main__":
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
    bundle, digest = package(ROOT, target / "release")
    print(f"{digest}  {bundle.relative_to(ROOT)}")
