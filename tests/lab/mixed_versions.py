"""D34 common-protocol test with the previous local D03 executables.

Run from the project root. Only built, trusted executables from this checkout
and a disposable synthetic PG cluster are used. No production URL or DSN.
"""
import argparse
import hashlib
import json
import re
import shutil
import subprocess
import tempfile
from pathlib import Path
from uuid import uuid4

from tests.ha.local import Candidate, require, wait_for
from tests.lab import sandbox

BASELINE = sandbox.ROOT / "local" / "d03"
SERVICES = ("ant-proxy", "ant-worker")
GROUP = "pd-routing"


def retained_cli(directory):
    # This private snapshot holds exactly three executables. Preserve the
    # original CLI filename: it also identifies that build's environment prefix.
    require(directory.is_dir() and not directory.is_symlink(), "missing local D03 snapshot")
    names = [p.name for p in directory.iterdir() if p.name not in SERVICES]
    require(len(names) == 1 and re.fullmatch(r"[a-z][a-z0-9]*", names[0]), "expected one D03 CLI")
    return names[0]


def digests(directory, cli_name):
    result = {}
    for name in (cli_name, *SERVICES):
        path = directory / name
        require(path.is_file() and not path.is_symlink(), "missing local binary: " + name)
        with path.open("rb") as stream:
            result["cli" if name == cli_name else name] = hashlib.file_digest(stream, "sha256").hexdigest()
    return result


def cli(lab, port, actor, *args, status=0):
    proc = subprocess.run(
        [lab.bins / lab.cli_name, "--json", "--non-interactive", *args],
        env={**lab.env, **lab.settings(TOKEN=lab.tokens[actor], URL=f"http://127.0.0.1:{port}")},
        cwd=lab.root, stdin=subprocess.DEVNULL, text=True, capture_output=True, timeout=15,
    )
    require(not any(t in proc.stdout + proc.stderr for t in lab.tokens.values()), "credential echoed")
    require(proc.returncode == status, f"{args[0]}: unexpected exit {proc.returncode}")
    return json.loads(proc.stdout or proc.stderr)


def run(directory):
    run_id = uuid4().hex
    print(json.dumps({"case": "D34", "run_id": run_id, "event": "start", "synthetic": True}), flush=True)
    old_cli = retained_cli(directory)
    previous = digests(directory, old_cli)
    current = digests(sandbox.BIN, sandbox.Lab.cli_name)
    require(all(previous[n] != current[n] for n in current), "builds must be distinct")
    with sandbox.disposable() as fixture:
        old, new = (Candidate(fixture, path) for path in (directory, sandbox.BIN))
        old.cli_name = old_cli
        _, p0 = old.proxy()
        _, p1 = new.proxy()
        expected = json.loads((sandbox.ROOT / "tests/contracts/d03.json").read_text())["capabilities"]
        require(cli(new, p0, "route-a", "capabilities") == expected, "not the D03 proxy")
        upgraded = cli(old, p1, "route-a", "capabilities")
        require(set(expected["features"]) < set(upgraded["features"]), "incompatible new proxy")
        require(cli(new, p0, "cache-b", "status")["pending"] is None, "unsupported count guessed")
        require(cli(new, p0, "cache-b", "pending", status=4)["code"] == "unsupported_feature",
                "missing capability did not stop the client")
        expected_ids = []
        cursor = None
        for seq, (writer, receiver, port, peer) in enumerate(
            ((new, old, p0, p1), (old, new, p1, p0), (new, new, p1, p1), (old, old, p0, p0)), 1
        ):
            # Alternate the notifying worker as well. Ensure its predecessor
            # has exited before counting the next batch as processed.
            worker = receiver.worker()
            command = ("send", GROUP, "cache-b", "question", "--key", f"d34-{seq}", "--body", f"q-{seq}")
            sent = cli(writer, port, "route-a", *command)
            require(cli(receiver, peer, "second-device", *command) == sent, "incompatible receipt")
            expected_ids.append(sent["message_id"])
            rows = cli(receiver, peer, "cache-b", "inbox", GROUP)["deliveries"]
            require([r["message_id"] for r in rows] == expected_ids, "delivery order or set changed")
            require(not cli(receiver, peer, "review-c", "inbox", GROUP)["deliveries"], "observer saw mail")
            after = ("--last-event-id", cursor) if cursor else ()
            event = cli(receiver, peer, "cache-b", "watch", "--once", *after)
            require(event["type"] == "inbox.updated" and event["position"] == seq, "event order changed")
            cursor = event["event_id"]
            wait_for(lambda: worker.poll() is None and
                     fixture.sql("SELECT count(*) FROM event_outbox WHERE hinted_at IS NULL") == "0",
                     "worker failed to drain events")
            sandbox.stop_process(worker)
        require(fixture.sql("SELECT count(*), count(DISTINCT message_id) FROM messages") == "4|4",
                "unexpected application writes")
    require(previous == digests(directory, old_cli) and current == digests(sandbox.BIN, sandbox.Lab.cli_name),
            "binary changed during test")
    print(json.dumps({"case": "D34", "run_id": run_id, "event": "local_pass", "synthetic": True,
                      "d03": previous, "current": current, "accepted": 4,
                      "replayed": 4, "event_position": 4, "collector_baseline": False}))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--save-d03", nargs="?", const=sandbox.Lab.cli_name, metavar="CLI",
                        help="preserve the previous release under local/d03; specify its original CLI name")
    args = parser.parse_args()
    if args.save_d03 is None:
        run(BASELINE)
        return
    require(re.fullmatch(r"[a-z][a-z0-9]*", args.save_d03), "invalid D03 CLI name")
    require(not BASELINE.exists(), "refusing to replace a previous baseline")
    BASELINE.parent.mkdir(mode=0o700, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=BASELINE.parent) as tmp:
        for name in (args.save_d03, *SERVICES):
            shutil.copy2(sandbox.BIN.parent / "release" / name, Path(tmp) / name)
        run(Path(tmp))
        Path(tmp).rename(BASELINE)


if __name__ == "__main__":
    main()
