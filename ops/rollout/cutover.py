"""One deterministic, disposable T17 rehearsal. No network or database driver."""

from .common import Invalid, choice, code, digest, fields, number, require, rows, sha, unique
from .snapshots import inventory, materialize, replay, revocations
from .value import BACKENDS, compare


PROOFS = {
    "index": ("T06 T10 T12 T17 T22 allowed denied empty_scope wrong_version timeout "
              "cancel restricted_before_ingest original negative withdrawal mailbox_unchanged"),
    "mail": "T03 T10 T11 T17 old_owner selected_history current_permissions no_old_cursors",
}


def approved_scope(case):
    return digest({k: case[k] for k in ("kind", "comparison_sha256", "old", "new", "head",
                                         "source", "oracle", "proofs")})


def preflight(case, comparison, kind):
    fields(case, "origin kind comparison_sha256 old new head writers operator reviewer approval "
           "proofs source oracle freeze staged live rollback")
    require(case["origin"] == "synthetic" and case["kind"] == kind, "synthetic_only")
    result = compare(comparison)
    require(result["origin"] == "synthetic" and result["meets_threshold"]
            and case["comparison_sha256"] == result["comparison_sha256"], "L01_required")
    require(case["writers"] == ["old"], "old_must_be_sole_writer")
    number(case["head"], 1)
    if kind == "index":
        choice(case["old"], ("catalog", *BACKENDS))
        require(case["old"] != case["new"] == result["selected_backend"], "wrong_backend")
    else:
        require(case["old"] == "legacy" and case["new"] == "proxy", "wrong_transport")
    original = materialize(kind, case["source"], case["old"])
    require(original["workspace"] == comparison["context"]["workspace"], "cross_workspace")
    if kind == "index":
        accessible = {a["kind"] for a in original["index"].values() if a["readers"]}
        require({"method", "counterexample"} <= accessible,
                "missing_method_or_counterexample")
    unique(sha(v) for v in fields(case["proofs"], PROOFS[kind]).values())
    approval = fields(case["approval"], "owner approval_sha256 scope_sha256")
    sha(approval["approval_sha256"])
    unique([code(case["operator"]), code(case["reviewer"]), code(approval["owner"])])
    require(approval["owner"] == original["owner"] and approval["scope_sha256"] == approved_scope(case),
            "owner_approval_mismatch")
    require(digest(case["oracle"]) == digest(inventory(kind, original)), "source_ledger_mismatch")
    return original


def _fence(proof, head, state):
    fields(proof, "writers head in_flight snapshot_sha256")
    require(proof["writers"] == [] and number(proof["in_flight"]) == 0
            and number(proof["head"]) == head and proof["snapshot_sha256"] == digest(state),
            "freeze_unconfirmed")


class Cutover:
    """Only one write authority. An import is staged, never mirrored into a live peer."""

    def __init__(self, kind):
        self.kind = choice(kind, PROOFS)
        self.trace = []
        self.old = self.new = None

    def _move(self, writer):
        previous = self.trace[-1] if self.trace else None
        require(previous in (None, "off") or writer == "off", "freeze_required")
        self.trace.append(writer)

    def _run(self, case, comparison):
        self.old = preflight(case, comparison, self.kind)
        self._move("old")
        self._move("off")
        _fence(case["freeze"], case["head"], case["source"])
        self.new = materialize(self.kind, case["source"], case["new"])
        require(digest(case["staged"]) == digest(self.new), "staging_mismatch")
        self._move("new")

        # For a rollback close the new writer *before* reconciling the tail.
        rollback = case["rollback"]
        if rollback is not None:
            self._move("off")
        live = fields(case["live"], "head events events_sha256 revocations_sha256 oracle readback")
        events = rows(live["events"], 0, 1000)
        require(number(live["head"]) == case["head"] + len(events)
                and live["events_sha256"] == digest(events), "delta_incomplete")
        current = replay(self.kind, case["source"], case["head"], events)
        if rollback is not None:
            fields(rollback, "freeze current_acl readback")
            _fence(rollback["freeze"], live["head"], current)
        self.new = materialize(self.kind, current, case["new"])
        require(live["revocations_sha256"] == revocations(current), "revocations_incomplete")
        require(digest(live["oracle"]) == digest(inventory(self.kind, self.new))
                and digest(live["readback"]) == digest(self.new), "live_mismatch")
        if rollback is None:
            return "switched"
        require(rollback["current_acl"] is True, "legacy_cannot_enforce_acl")
        # Repair the offline old copy from the frozen baseline and the full log.
        restored = materialize(self.kind, current, case["old"])
        require(digest(rollback["readback"]) == digest(restored), "rollback_mismatch")
        self.old = restored
        self._move("old")
        return "rolled_back"

    def run(self, case, comparison):
        require(not self.trace, "single_rehearsal_only")
        issue = None
        try:
            status = self._run(case, comparison)
        except Invalid as exc:
            status = "read_only" if self.trace else "refused"
            if not self.trace or self.trace[-1] != "off":
                self._move("off")
            issue = str(exc)
        writer = self.trace[-1]
        active = {"old": self.old, "new": self.new, "off": None}[writer]
        return {"origin": "synthetic", "kind": self.kind, "status": status, "issue": issue,
                "admitted": False, "writer_trace": self.trace,
                "mail_writer": writer if self.kind == "mail" else "unchanged",
                "active_sha256": digest(active) if active is not None else None}
