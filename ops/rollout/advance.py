"""Synthetic L04 guard: each transition consumes the preceding review exactly once."""

import stat

from .common import choice, code, digest, fields, number, read, require, sha, unique, write_new
from .cutover import Cutover
from .value import BACKENDS, compare


def _checkpoint(check, seen):
    fields(check, "restore_sha256 revoke_sha256 lost recovery_ms reconciled_ms cleanup_ms "
           "next_denied inflight_denied restored_acl_equal")
    proofs = unique(sha(check[k]) for k in ("restore_sha256", "revoke_sha256"))
    require(not seen.intersection(proofs), "reused_checkpoint")
    seen.update(proofs)
    number(check["lost"], 0, 0)
    number(check["recovery_ms"], 1, 300_000)
    number(check["reconciled_ms"], 0, 300_000)
    number(check["cleanup_ms"], 0, 900_000)
    require(all(check[k] is True for k in ("next_denied", "inflight_denied", "restored_acl_equal")),
            "restore_or_revocation_failed")


def _step(step, data, previous, scopes, proofs):
    fields(step, "origin previous_sha256 checkpoint scope owner reviewer owner_approval_sha256 "
           "exit_plan_sha256 current_backend current_mail index mail")
    require(step["origin"] == "synthetic" and step["previous_sha256"] == previous,
            "stale_or_non_synthetic_step")
    _checkpoint(step["checkpoint"], proofs)
    scope = fields(step["scope"], "workspace group source_class")
    workspace = code(scope["workspace"])
    group = code(scope["group"])
    require(workspace == data["context"]["workspace"], "cross_workspace")
    existing = group == data["context"]["trial_group"] or any(k[1] == group for k in scopes)
    if scope["source_class"] is not None:
        choice(scope["source_class"], ("git", "site_summary"))
        require(existing, "cannot_add_group_and_source_together")
    else:
        require(not existing, "group_already_present")
    key = (workspace, group, scope["source_class"])
    require(key not in scopes, "duplicate_scope")
    scopes.add(key)
    unique([code(step["owner"]), code(step["reviewer"])])
    require(sha(step["owner_approval_sha256"]) not in proofs, "reused_approval")
    proofs.add(step["owner_approval_sha256"])
    sha(step["exit_plan_sha256"])
    backend = choice(step["current_backend"], ("catalog", *BACKENDS))
    mail = choice(step["current_mail"], ("legacy", "proxy"))
    for kind, old, needed in (("index", backend, backend != data["selected_backend"]),
                              ("mail", mail, mail == "legacy")):
        case = step[kind]
        if not needed:
            require(case is None, "unexpected_migration")
            continue
        # Do not trust a pasted success status or an applicability switch.
        result = Cutover(kind).run(case, data)
        require(result["status"] == "switched" and case["old"] == old
                and case["source"]["workspace"] == workspace and case["source"]["group"] == group,
                "applicable_migration_required")
    return digest(step)


def advance(folder, proposal, comparison):
    value = compare(comparison)
    require(value["origin"] == "synthetic" and value["meets_threshold"], "synthetic_L01_required")
    previous = value["comparison_sha256"]
    scopes, proofs = set(), set()
    if folder.is_symlink() or folder.exists():
        require(stat.S_ISDIR(folder.lstat().st_mode), "directory_required")
        for i, path in enumerate(sorted(folder.iterdir()), 1):
            require(path.name == f"{i:08d}.json", "batch_chain_gap")
            previous = _step(read(path), comparison, previous, scopes, proofs)
    head = _step(proposal, comparison, previous, scopes, proofs)
    folder.mkdir(mode=0o700, exist_ok=True)
    write_new(folder / f"{len(scopes):08d}.json", proposal)
    return {"origin": "synthetic", "admitted": False, "status": "simulated_one_scope",
            "batch": len(scopes), "head_sha256": head, "next_requires_checkpoint": True}
