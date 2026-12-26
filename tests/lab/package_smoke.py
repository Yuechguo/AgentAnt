"""Build a lab archive and exercise its four entrypoints in a fresh directory."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
from ops.package_lab import package
from test_clients import Launcher


def main():
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
    archive, digest = package(ROOT, target / "release")
    print(f"{digest}  {archive.relative_to(ROOT)}", flush=True)
    # Only unpack bytes just built from this checkout. Never run a supplied archive.
    with TemporaryDirectory(dir="/tmp", prefix="ant-bundle-") as scratch:
        root = Path(scratch) / "antcolony-lab"
        with tarfile.open(archive) as tar:
            for entry in tar:
                path = Path(entry.name)
                if not entry.isfile() or path.is_absolute() or ".." in path.parts or path.parts[0] != root.name:
                    raise RuntimeError("unexpected archive member")
                dest = Path(scratch) / path
                dest.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
                with dest.open("xb") as file, tar.extractfile(entry) as data:
                    file.write(data.read())
                dest.chmod(entry.mode & 0o700)
        command = [sys.executable, "-I", "-B", "run_lab.py", "--verify-only"]
        subprocess.run(command, cwd=root, check=True, timeout=15)
        # Make it possible to compare the tested archive with independent
        # load and recovery runs, even after their build directory is gone.
        manifest = json.loads((root / "lab-manifest.json").read_bytes())
        binaries = {Path(name).name: item["sha256"] for name, item in manifest["files"].items()
                    if item["executable"]}
        print(json.dumps({"event": "unpacked_build", "archive_sha256": digest,
                          "migration": manifest["migration"], "sha256": binaries}), flush=True)
        suite = unittest.defaultTestLoader.loadTestsFromTestCase(Launcher)
        for test in suite:
            test.bundle = root
        if not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful():
            raise SystemExit(1)
        # A mixed-version or incomplete copy must fail before provisioning PGDATA.
        (root / "apps/console/dist/index.html").write_bytes(b"wrong console")
        result = subprocess.run(command, cwd=root, capture_output=True, timeout=15)
        if result.returncode != 1 or b"Invalid lab bundle" not in result.stderr:
            raise RuntimeError("corrupt lab bundle was not rejected")
        print("Package integrity: modified console rejected before launch")


if __name__ == "__main__":
    main()
