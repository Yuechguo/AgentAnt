"""Offline only. Even structurally complete release reviews exit nonzero."""

import argparse
import json
from pathlib import Path

from .advance import advance
from .common import Invalid, digest, read, write_new
from .cutover import Cutover
from .evidence import CHECKS, DEPENDENCIES, INCIDENTS, REVIEWS, ROLES, review
from .release import collect, manifest, verify
from .value import compare


class Parser(argparse.ArgumentParser):
    def error(self, message):
        # argparse's default error includes the offending argv.
        raise Invalid("invalid_arguments")


def parser():
    p = Parser(prog="python3 -m ops.rollout", description=__doc__, allow_abbrev=False)
    commands = p.add_subparsers(dest="command", required=True)
    for name in ("manifest", "collect", "verify", "review"):
        action = commands.add_parser(name, allow_abbrev=False)
        if name == "review":
            action.add_argument("target", choices=REVIEWS)
        action.add_argument("bundle", type=Path)
        if name == "collect":
            action.add_argument("report", type=Path)
        if name in ("collect", "verify", "review"):
            action.add_argument("--head", required=name == "verify")
    commands.add_parser("requirements").add_argument("kind", choices=CHECKS)
    for name in ("compare", "switch", "migrate", "advance"):
        action = commands.add_parser(name, allow_abbrev=False)
        action.add_argument("comparison", type=Path)
        if name == "compare":
            action.add_argument("--paired", action="store_true")
        else:
            action.add_argument("scenario", type=Path)
        if name == "advance":
            action.add_argument("journal", type=Path)
        if name in ("switch", "migrate"):
            action.add_argument("--snapshot", type=Path)
    return p


def execute(args):
    action = args.command
    if action == "requirements":
        k = args.kind
        return 0, {"checks": CHECKS[k].split(), "signoffs": ROLES.get(k, "P U").split(),
                   "prerequisites": DEPENDENCIES.get(k, "").split(), "incidents": INCIDENTS.split()}
    if action == "manifest":
        doc = manifest(args.bundle)
        return 0, {"status": "manifest_created", "candidate_sha256": doc["candidate_sha256"],
                   "head_sha256": doc["candidate_sha256"], "artifacts": len(doc["artifacts"])}
    if action == "collect":
        r = read(args.report)
        head = collect(args.bundle, r, args.head)
        return int(r["result"] != "observed"), {"status": "archived", "result": r["result"],
                                                "report_sha256": digest(r), "head_sha256": head}
    if action == "verify":
        doc, reports, head = verify(args.bundle, args.head)
        return 0, {"status": "integrity_only", "candidate_sha256": doc["candidate_sha256"],
                   "head_sha256": head, "runs": len(reports),
                   "negative_runs": sum(r["result"] != "observed" for r in reports)}
    if action == "review":
        report = review(args.target, *verify(args.bundle), args.head)
        return (1 if report["problems"] else 3), report
    data = read(args.comparison)
    if action == "compare":
        result = compare(data)
        if not args.paired:
            result.pop("paired")
        return int(not result["meets_threshold"]), result
    case = read(args.scenario)
    if action == "advance":
        return 0, advance(args.journal, case, data)
    run = Cutover({"switch": "index", "migrate": "mail"}[action])
    result = run.run(case, data)
    if result["status"] not in ("switched", "rolled_back"):
        return 1, result
    if args.snapshot is not None:
        active = run.new if result["status"] == "switched" else run.old
        write_new(args.snapshot, {**result, "state": active})
    return 0, result


def main(argv=None):
    try:
        status, output = execute(parser().parse_args(argv))
    except Invalid as exc:
        status, output = 2, {"status": "blocked", "issue": str(exc)}
    except (OSError, ValueError, OverflowError, RecursionError):
        status, output = 2, {"status": "blocked", "issue": "invalid_or_unavailable_input"}
    print(json.dumps({**output, "admitted": False}, sort_keys=True, allow_nan=False))
    return status


if __name__ == "__main__":
    raise SystemExit(main())
