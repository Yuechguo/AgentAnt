"""Entrypoint copied to the root of the unpacked Linux lab bundle."""

import hashlib
import json
import os
from pathlib import Path
import platform
import sys


def verify(root):
    # The outer archive digest must be checked independently. This second
    # check catches partial copies or a mix of console and binary versions.
    manifest = root / "lab-manifest.json"
    if manifest.is_symlink() or not manifest.is_file():
        raise ValueError
    doc = json.loads(manifest.read_bytes())
    if (doc["synthetic_only"] is not True or doc["profile"] != "release"
            or platform.system() != "Linux" or doc["arch"] != platform.machine()):
        raise ValueError
    actual = {}
    for path in root.rglob("*"):
        if path.is_symlink():
            raise ValueError
        if path == manifest or path.is_dir():
            continue
        if not path.is_file():
            raise ValueError
        with path.open("rb") as stream:
            checksum = hashlib.file_digest(stream, "sha256").hexdigest()
        name = path.relative_to(root).as_posix()
        actual[name] = {"sha256": checksum, "executable": bool(path.stat().st_mode & 0o100)}
    if actual != doc["files"]:
        raise ValueError
    return doc["version"]


def main():
    root = Path(__file__).resolve().parent
    try:
        version = verify(root)
    except (KeyError, ValueError, OSError, TypeError):
        raise SystemExit("Invalid lab bundle. Verify its archive hash and unpack in a fresh directory.") from None
    if sys.argv[1:] == ["--verify-only"]:
        print(f"AntColony {version}: lab bundle verified (synthetic only)")
        return
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(root))
    os.environ.pop("CARGO_TARGET_DIR", None)
    os.environ.pop("ANTCOLONY_LAB_INGEST", None)
    from tests.lab import sandbox

    sandbox.BIN = root / "bin"
    sandbox.main()


if __name__ == "__main__":
    main()
