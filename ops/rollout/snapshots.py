"""Synthetic T17 stores. Rebuild a restricted index OR a transactional mailbox."""

from copy import deepcopy

from .common import choice, code, digest, fields, ids, number, require, rows, sha, unique


RECEIPTS = ("queued", "received", "read", "done", "declined", "expired", "revoked")
BASE = "workspace group owner policy_rev members revoked "


def _bindings(source):
    members = {}
    for member in rows(source["members"], 2):
        fields(member, "agent epoch owner")
        agent = code(member["agent"])
        code(member["owner"])
        require(agent not in members, "duplicate_member")
        members[agent] = number(member["epoch"], 1)
    require(set(ids(source["revoked"], 0)) <= members.keys(), "unknown_revocation")
    return members


def _binding(ref, members):
    fields(ref, "agent epoch")
    agent = code(ref["agent"])
    require(members.get(agent) == number(ref["epoch"], 1), "stale_membership")
    return agent


def _audience(value, members):
    return set(unique(_binding(ref, members) for ref in rows(value)))


def _index(source, members, active):
    tombstones = ids(source["withdrawn"], 0)
    index = {}
    searchable = {a: [] for a in members}
    for pin in rows(source["pins"], 0):
        fields(pin, "source asset version kind content_sha256 locator_sha256 readers")
        asset = code(pin["asset"])
        require(asset not in index and asset not in tombstones, "duplicate_or_withdrawn_asset")
        code(pin["source"])
        number(pin["version"], 1)
        choice(pin["kind"], ("method", "summary", "counterexample", "skill"))
        sha(pin["content_sha256"])
        sha(pin["locator_sha256"])
        permitted = _audience(pin["readers"], members) & active
        # Set effective ACLs before staging. Never expose a broad fallback index.
        index[asset] = {**pin, "readers": [r for r in pin["readers"] if r["agent"] in permitted],
                        "read_only": True}
        for agent in permitted:
            searchable[agent].append([asset, pin["version"], pin["content_sha256"]])
    return {"default_access": "deny", "index": index, "searchable": searchable,
            "withdrawn": tombstones, "mailbox_sha256": sha(source["mailbox_sha256"])}


def _tasks(source, members, active):
    plans, items, audiences = {}, {}, {}
    for plan in rows(source["plans"]):
        fields(plan, "task version digest participants")
        task = code(plan["task"])
        require(task not in plans, "duplicate_plan")
        number(plan["version"], 1)
        sha(plan["digest"])
        audiences[task] = _audience(plan["participants"], members)
        plans[task] = {**plan, "active": sorted(active & audiences[task])}
    for item in rows(source["items"]):
        fields(item, "task item plan_version item_version assignment_epoch assignee state")
        task, key = code(item["task"]), code(item["item"])
        require(key not in items and task in plans and
                number(item["plan_version"]) == plans[task]["version"], "stale_or_duplicate_item")
        number(item["item_version"], 1)
        number(item["assignment_epoch"])
        state = choice(item["state"], ("claimed", "submitted", "suspended", "available"))
        if state in ("claimed", "submitted"):
            require(item["assignment_epoch"] > 0 and
                    _binding(item["assignee"], members) in active & audiences[task],
                    "unauthorized_assignment")
        else:
            require(item["assignee"] is None, "unexpected_assignee")
        items[key] = item
    return plans, items, audiences


def _mail(source, members, active):
    plans, items, audiences = _tasks(source, members, active)
    messages, deliveries, threads = {}, {}, {}
    unread = {a: 0 for a in members}
    visible = {a: [] for a in members}
    last_seq = {a: 0 for a in members}
    accepted = []
    for letter in rows(source["history"]):
        fields(letter, "message thread task sender sent_ms origin content_sha256 deliveries")
        msg, thread = code(letter["message"]), code(letter["thread"])
        require(msg not in messages, "duplicate_message")
        code(letter["origin"])
        number(letter["sent_ms"], 1)
        sha(letter["content_sha256"])
        sender = _binding(letter["sender"], members)
        audience = {sender}
        if sender in active:
            visible[sender].append(msg)
        messages[msg] = {k: v for k, v in letter.items() if k != "deliveries"}
        for delivery in rows(letter["deliveries"], 1, 100):
            fields(delivery, "delivery recipient seq state")
            did = code(delivery["delivery"])
            agent = _binding(delivery["recipient"], members)
            require(did not in deliveries and agent not in audience, "duplicate_delivery")
            audience.add(agent)
            last_seq[agent] = number(delivery["seq"], last_seq[agent] + 1)
            status = choice(delivery["state"], RECEIPTS)
            deliveries[did] = {**delivery, "message": msg}
            accepted.append([msg, agent, members[agent]])
            if agent in active and status not in ("revoked", "expired"):
                visible[agent].append(msg)
                unread[agent] += int(status in ("queued", "received"))
        if letter["task"] is not None:
            require(audience <= audiences.get(code(letter["task"]), set()), "not_task_participant")
        task, original = threads.setdefault(thread, (letter["task"], audience))
        require(letter["task"] == task and audience <= original, "thread_expanded")
    # Never import a transport cursor, trigger existing deliveries again or run mail.
    return {"plans": plans, "items": items, "messages": messages, "deliveries": deliveries,
            "visible": visible, "unread": unread, "accepted": sorted(accepted),
            "cursors": [], "import_notifications": [], "auto_actions": []}


def materialize(kind, source, endpoint):
    """Produce the complete canonical read-back, not just counts or an 'OK' flag."""
    choice(kind, ("index", "mail"))
    fields(source, BASE + ("pins withdrawn mailbox_sha256" if kind == "index" else "plans items history"))
    members = _bindings(source)
    active = members.keys() - set(source["revoked"])
    store = {"workspace": code(source["workspace"]), "group": code(source["group"]),
             "owner": code(source["owner"]), "policy_rev": number(source["policy_rev"], 1),
             "members": source["members"], "revoked": source["revoked"], "endpoint": endpoint}
    store.update((_index if kind == "index" else _mail)(source, members, active))
    return deepcopy(store)


def inventory(kind, store):
    """Independent freeze/client ledger fields required in addition to store read-back."""
    keys = (("index", "searchable", "withdrawn", "mailbox_sha256") if kind == "index" else
            ("accepted", "unread", "visible", "plans", "items"))
    return {k: store[k] for k in ("members", "revoked", "policy_rev", *keys)}


def _revoke(state, ref, members):
    agent = _binding(ref, members)
    require(agent not in state["revoked"], "duplicate_revocation")
    state["revoked"].append(agent)
    state["policy_rev"] += 1
    for item in state.get("items", []):
        if item["assignee"] == ref:
            item.update(assignee=None, state="suspended", item_version=item["item_version"] + 1,
                        assignment_epoch=item["assignment_epoch"] + 1)


def _index_delta(state, op, payload, members):
    choice(op, ("withdraw", "replace"))
    fields(payload, "asset version replacement approval_sha256")
    sha(payload["approval_sha256"])
    pin = next((p for p in state["pins"] if p["asset"] == code(payload["asset"])), None)
    require(pin is not None and number(payload["version"]) == pin["version"], "stale_asset")
    replacement = payload["replacement"]
    if op == "withdraw":
        require(replacement is None, "unexpected_replacement")
        state["withdrawn"].append(pin["asset"])
        state["pins"].remove(pin)
        state["policy_rev"] += 1
    else:
        fields(replacement, pin.keys())
        require(all(replacement[k] == pin[k] for k in ("source", "asset", "kind"))
                and number(replacement["version"]) > pin["version"]
                and _audience(replacement["readers"], members) <= _audience(pin["readers"], members)
                and not (_audience(replacement["readers"], members) & set(state["revoked"])),
                "unapproved_asset_change")
        pin.update(replacement)


def _mail_delta(state, op, payload, members):
    choice(op, ("send", "receipt"))
    if op == "send":
        fields(payload, state["history"][0].keys())
        participants = {_binding(payload["sender"], members)}
        for delivery in rows(payload["deliveries"]):
            fields(delivery, "delivery recipient seq state")
            participants.add(_binding(delivery["recipient"], members))
            require(delivery["state"] == "queued", "invalid_new_receipt")
        require(not participants & set(state["revoked"]), "revoked_participant")
        state["history"].append(payload)
    else:
        fields(payload, "delivery recipient state")
        who = _binding(payload["recipient"], members)
        did = code(payload["delivery"])
        old = next((d for m in state["history"] for d in m["deliveries"] if d["delivery"] == did), None)
        require(old is not None and old["recipient"] == payload["recipient"]
                and who not in state["revoked"], "invalid_receipt_actor")
        following = {"queued": "received", "received": "read", "read": "done"}
        require(following.get(old["state"]) == choice(payload["state"], RECEIPTS), "invalid_receipt")
        old["state"] = payload["state"]


def replay(kind, source, head, events):
    """Unknown events, gaps, duplicates and unsupported live edits stop rollback."""
    state = deepcopy(source)
    members = _bindings(state)
    for seq, event in enumerate(rows(events, 0, 1000), head + 1):
        fields(event, "seq op payload")
        require(number(event["seq"]) == seq, "delta_gap")
        op, payload = event["op"], deepcopy(event["payload"])
        if op == "revoke":
            _revoke(state, payload, members)
        else:
            (_index_delta if kind == "index" else _mail_delta)(state, op, payload, members)
        materialize(kind, state, "staging")
    return state


def revocations(state):
    return digest({"policy_rev": state["policy_rev"], "revoked": state["revoked"],
                   "withdrawn": state.get("withdrawn", [])})
