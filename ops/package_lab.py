"""Package only explicit, synthetic Linux lab inputs, never a release approval."""

import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import platform
import re
import tarfile
import tempfile
import tomllib


ROOT = Path(__file__).resolve().parents[1]
BINARIES = ("antcolony", "ant-proxy", "ant-worker", "ant-collector", "examples/lab_migrate")
FIXTURES = (
    "tests/__init__.py", "tests/isolation/git_methods.py",
    "tests/lab/sandbox.py", "tests/lab/loopback.py", "tests/lab/model_lab.py", "tests/lab/support_lab.py",
    "tests/lab/seed.sql", "tests/lab/jobs.sql",
    "tests/fixtures/svc-results/full/summary.json", "tests/fixtures/svc-results/steady/summary.json",
)
GRANTS = ("contexts", "experts", "flow", "knowledge", "library", "limits", "models", "receipts",
          "references", "tasks")
CONSOLE = "apps/console/dist"


def read(path):
    if not path.is_file() or path.resolve() != path:
        raise ValueError(f"Missing or linked lab input: {path.name}")
    return path.read_bytes()


def members(root, release):
    yield "run_lab.py", read(root / "deploy/run_lab.py")
    yield "README.md", read(root / "deploy/lab.md")
    for name in BINARIES:
        binary = read(release / name)
        if not binary.startswith(b"\x7fELF") or not os.access(release / name, os.X_OK):
            raise ValueError(f"Not an executable ELF: {name}")
        yield f"bin/{name}", binary
    for name in FIXTURES:
        yield name, read(root / name)
    folder = root / "tests/lab/grants"
    if {p.stem for p in folder.glob("*.sql")} != set(GRANTS):
        raise ValueError("Review the SQL grant inventory before bundling")
    for grant in GRANTS:
        file = folder / f"{grant}.sql"
        yield file.relative_to(root).as_posix(), read(file)
    index = read(root / CONSOLE / "index.html")
    yield f"{CONSOLE}/index.html", index
    # Bundle only the hashed assets referenced by the production entrypoint.
    assets = re.findall(r'(?:src|href)="/console/assets/([^"]+)"', index.decode())
    if (sorted(Path(name).suffix for name in assets) != [".css", ".js"]
            or not all(re.fullmatch(r"index-[\w-]+\.(js|css)", name) for name in assets)):
        raise ValueError("Expected one JS and one CSS entry; check the console build")
    for asset in sorted(assets):
        name = f"{CONSOLE}/assets/{asset}"
        yield name, read(root / name)


def package(root, release):
    if platform.system() != "Linux":
        raise ValueError("Linux only")
    version = tomllib.loads(read(root / "Cargo.toml").decode())["workspace"]["package"]["version"]
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        raise ValueError("Unexpected lab version")
    arch = platform.machine()
    if arch not in ("x86_64", "aarch64"):
        raise ValueError("Unsupported host architecture")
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
                header = tarfile.TarInfo("antcolony-lab/" + name)
                header.mode = 0o700 if executable else 0o600
                header.size = len(data)
                archive.addfile(header, io.BytesIO(data))

            for name, data in members(root, release):
                executable = name.startswith("bin/")
                metadata["files"][name] = {"sha256": hashlib.sha256(data).hexdigest(), "executable": executable}
                add(name, data, executable)
            add("lab-manifest.json", json.dumps(metadata, sort_keys=True).encode())
        tmp.flush()
        tmp.seek(0)
        sha = hashlib.file_digest(tmp, "sha256").hexdigest()
        output = out / f"antcolony-lab-{version}-linux-{arch}-{sha[:16]}.tar.gz"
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
