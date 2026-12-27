"""Stage the anonymous, single-platform CLI kit in a fresh Vite build."""

import hashlib
import json
import os
from pathlib import Path
import platform
import re
import tomllib


ROOT = Path(__file__).resolve().parents[1]
CONSOLE = "apps/console/dist"
SKILLS = ("agentant-install", "agentant", "agentant-collaboration")
ELF_MACHINE = {"x86_64": 62, "aarch64": 183}


def read(path):
    if not path.is_file() or path.resolve() != path:
        raise ValueError(f"Missing or linked build input: {path.name}")
    return path.read_bytes()


def platform_version(root):
    if platform.system() != "Linux":
        raise ValueError("Linux only")
    version = tomllib.loads(read(root / "Cargo.toml").decode())["workspace"]["package"]["version"]
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        raise ValueError("Unexpected version")
    arch = platform.machine()
    if arch not in ELF_MACHINE:
        raise ValueError("Unsupported host architecture")
    return arch, version


def client_files(root, release, arch, version):
    # No directory walks: only the matching CLI and its three embedded manuals
    # are public. Nothing from the sandbox, the user's HOME or Library.
    image = read(release / "agentant")
    if (not image.startswith(b"\x7fELF\x02\x01") or not os.access(release / "agentant", os.X_OK)
            or int.from_bytes(image[18:20], "little") != ELF_MACHINE[arch]):
        raise ValueError("Expected a native Linux release CLI")
    files = {"agentant": image}
    for skill in SKILLS:
        name = f"skills/{skill}/SKILL.md"
        body = read(root / name)
        if not body or body not in image:
            raise ValueError(f"Rebuild the CLI with the current {skill} skill")
        files[name] = body
    manifest = {"os": "linux", "arch": arch, "version": version,
                "sha256": hashlib.sha256(image).hexdigest()}
    files["release.json"] = (json.dumps(manifest, sort_keys=True) + "\n").encode()
    return files


def publish(root, release):
    dest = root / CONSOLE / "install"
    read(dest / "index.html")
    files = client_files(root, release, *platform_version(root))
    # Vite empties dist before each build. Refuse to merge into an existing
    # kit and write the manifest last, after the download and guides exist.
    (dest / "skills").mkdir()
    for name, data in files.items():
        path = dest / name
        if path.parent != dest:
            path.parent.mkdir()
        with path.open("xb") as output:
            output.write(data)
    return files["release.json"].decode().strip()


if __name__ == "__main__":
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
    print("Public CLI kit: /console/install/", publish(ROOT, target / "release"))
