"""D34 common-protocol test with the previous local D03 executables.

Run from the project root. Only built, trusted executables from this checkout
and a disposable synthetic PG cluster are used. No production URL or DSN.
"""
import argparse
import hashlib
import json
import shutil
import subprocess
import tempfile
from pathlib import Path
from uuid import uuid4

from tests.ha.local import Candidate, require, wait_for
from tests.lab import sandbox

BASELINE = sandbox.ROOT / "local" / "d03"
NAMES = ("antcolony", "ant-proxy", "ant-worker")
GROUP = "pd-routing"


def digests(directory):
    result = {}
    for name in NAMES:
        path = directory / name
        require(path.is_file() and not path.is_symlink(), "missing local binary: " + name)
        with path.open("rb") as stream:
            result[name] = hashlib.file_digest(stream, "sha256").hexdigest()
    return result


def cli(lab, port, actor, *args, status=0):
    proc = subprocess.run(
        [lab.bins / "antcolony", "--json", "--non-interactive", *args],
        env={**lab.env, "ANTCOLONY_TOKEN": lab.tokens[actor],
             "ANTCOLONY_URL": f"http://127.0.0.1:{port}"},
        cwd=lab.root, stdin=subprocess.DEVNULL, text=True, capture_output=True, timeout=15,
    )
    require(not any(t in proc.stdout + proc.stderr for t in lab.tokens.values()), "credential echoed")
    require(proc.returncode == status, f"{args[0]}: unexpected exit {proc.returncode}")
    return json.loads(proc.stdout or proc.stderr)


def run(directory):
    run_id = uuid4().hex
    print(json.dumps({"case": "D34", "run_id": run_id, "event": "start", "synthetic": True}), flush=True)
    previous = digests(directory)
    current = digests(sandbox.BIN)
    require(all(previous[n] != current[n] for n in NAMES), "builds must be distinct")
    with sandbox.disposable() as fixture:
        old, new = (Candidate(fixture, path) for path in (directory, sandbox.BIN))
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
    require(previous == digests(directory) and current == digests(sandbox.BIN), "binary changed during test")
    print(json.dumps({"case": "D34", "run_id": run_id, "event": "local_pass", "synthetic": True,
                      "d03": previous, "current": current, "accepted": 4,
                      "replayed": 4, "event_position": 4, "collector_baseline": False}))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--save-d03", action="store_true",
                        help="test the previous target/release and preserve it once under ignored local/d03")
    args = parser.parse_args()
    if not args.save_d03:
        run(BASELINE)
        return
    require(not BASELINE.exists(), "refusing to replace a previous baseline")
    BASELINE.parent.mkdir(mode=0o700, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=BASELINE.parent) as tmp:
        for name in NAMES:
            shutil.copy2(sandbox.BIN.parent / "release" / name, Path(tmp) / name)
        run(Path(tmp))
        Path(tmp).rename(BASELINE)


if __name__ == "__main__":
    main()
