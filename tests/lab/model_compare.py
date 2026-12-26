"""T14: direct vs. Rust proxy on one loopback mock, fixed workload, no external targets."""

import argparse
from contextlib import ExitStack, closing
import json
import math
import os
from pathlib import Path
import time
import uuid

from model_lab import CHAT, CONTROL, OUTPUT, PACE, UPSTREAM, chat, open_local, prepare, selection, upstream
from sandbox import disposable


def require(condition, label):
    if not condition:
        raise RuntimeError(label)


def configure(lab, port, version, level):
    with closing(open_local(port, CONTROL, selection(version, level), lab=lab)) as conn:
        with conn.getresponse() as response:
            require(response.status == 200, "synthetic model control denied")
            require(json.loads(response.read()) == {"status": "configured", "version": version + 1},
                    "unexpected selection receipt")


def events(response):
    require(response.status == 200, f"unexpected stream status {response.status}")
    require(response.getheader("Content-Type", "").startswith("text/event-stream"), "wrong stream type")
    while line := response.readline(17000):
        line = line.strip()
        if not line:
            continue
        require(line.startswith(b"data: "), "invalid event")
        if line == b"data: [DONE]":
            return
        yield json.loads(line[6:])
    raise RuntimeError("stream interrupted")


def timed(port, lab):
    body = chat("pace window_ms=60000", stream=True)
    if lab is None:
        body["stream_options"] = {"include_usage": True}
    else:
        body["context"] = {"excerpt": "window_ms=60000"}
    start = time.perf_counter_ns()
    elapsed = None
    output = []
    with closing(open_local(port, CHAT if lab else UPSTREAM, body, lab=lab)) as conn:
        with conn.getresponse() as response:
            for packet in events(response):
                for choice in packet["choices"]:
                    if content := choice["delta"].get("content"):
                        if elapsed is None:
                            # HTTP status, role-only events, blanks and keepalives
                            # are not content and therefore cannot end TTFT.
                            elapsed = (time.perf_counter_ns() - start) / 1e6
                        output.append(content)
    require(tuple(output) == OUTPUT and elapsed is not None, "output length or content changed")
    return elapsed


def resources(pid):
    root = Path("/proc") / str(pid)
    # Split past '(comm)' first; Linux fields 14 and 15 are user/system ticks.
    fields = (root / "stat").read_text().rsplit(")", 1)[1].split()
    cpu = (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
    memory = {line.split(":")[0]: int(line.split()[1]) for line in (root / "status").read_text().splitlines()
              if line.startswith(("VmRSS:", "VmHWM:"))}
    return {"cpu_seconds": cpu, "rss_kib": memory["VmRSS"], "process_hwm_kib": memory["VmHWM"],
            "fds": len(list((root / "fd").iterdir()))}


def first_frame(stack, lab, port, *, slow=False):
    body = chat("flood" if slow else "hold", stream=True)
    conn = stack.enter_context(closing(open_local(port, CHAT, body, lab=lab, slow=slow)))
    response = stack.enter_context(conn.getresponse())
    for packet in events(response):
        if any(c["delta"].get("content") for c in packet["choices"]):
            return response
    raise RuntimeError("no content before cancellation")


def disconnects(lab, proxy, port, mock):
    """Observe upstream TCP disconnects and capacity recovery; no client-side buffering of the flood."""
    require(mock.wait_for_active(0), "unexpected active mock request")
    summary = {}
    cancelled = "SELECT count(*) FROM model_traces WHERE status='cancelled'"
    settled = int(lab.sql(cancelled))
    for key, slow in (("cancel", False), ("slow_reader", True)):
        before = mock.disconnected
        with ExitStack() as stack:
            first_frame(stack, lab, port, slow=slow)
            started = time.monotonic()
            if slow:
                # Keep this downstream connection open, but do not consume it.
                require(mock.wait_for_active(0), "slow reader held the upstream connection")
        require(mock.wait_for_active(0) and mock.disconnected > before, "upstream cancellation missing")
        elapsed = time.monotonic() - started
        require(elapsed < (6 if slow else 3), "late release of an upstream connection")
        # The slot is held through the final short transaction. Observe that
        # transaction before probing capacity; TCP close can happen earlier.
        settled += 1
        until = time.monotonic() + 3
        while int(lab.sql(cancelled)) < settled:
            require(time.monotonic() < until, "cancellation not settled")
            time.sleep(0.02)
        summary[key] = {"upstream_release_ms": round(elapsed * 1000, 2),
                        "active_upstreams": mock.active, **resources(proxy.pid)}
    # Both independent admission credits must be reusable concurrently.
    with ExitStack() as stack:
        first_frame(stack, lab, port)
        first_frame(stack, lab, port)
        require(mock.wait_for_active(2), "concurrent stream slots were not recovered")
    require(mock.wait_for_active(0), "slot probe left an active request")
    return {**summary, "recovered_slots": 2}


def compare(lab, proxy, port, mock, samples):
    require(1 <= samples <= 300, "samples must be in 1..300")
    report = {"run_id": uuid.uuid4().hex, "synthetic_only": True, "concurrency": 1, "samples_per_case": samples,
              "chunks": len(OUTPUT), "interval_ms": PACE * 1000, "cases": {}}
    version = 0
    for mode in ("direct", "off", "trace", "trace_context"):
        direct = mode == "direct"
        target = (mock.server_port, None) if direct else (port, lab)
        if not direct:
            configure(lab, port, version, mode)
            version += 1
        timed(*target)  # Unmeasured warmup for each case.
        count = mock.calls
        before = resources(proxy.pid)
        durations = sorted(timed(*target) for _ in range(samples))
        after = resources(proxy.pid)
        require(mock.calls == count + samples and not mock.bad_wire.is_set(), "upstream inputs changed or replayed")
        summary = {f"ttft_p{p}_ms": round(durations[math.ceil(samples * p / 100) - 1], 3) for p in (95, 99)}
        if not direct:
            summary.update({"proxy_cpu_seconds": round(after["cpu_seconds"] - before["cpu_seconds"], 4),
                            "proxy_process_hwm_kib": after["process_hwm_kib"], "proxy_rss_kib": after["rss_kib"]})
        report["cases"][mode] = summary
    require(lab.sql("SELECT count(*),count(label) FROM model_traces") == f"{2*(samples+1)}|{samples+1}",
            "recording modes did not match the workload")
    report["release"] = disconnects(lab, proxy, port, mock)
    require(not mock.bad_wire.is_set(), "invalid mock requests")
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--samples", type=int, default=100, choices=range(1, 301), metavar="1..300")
    args = parser.parse_args()
    with disposable() as lab, upstream() as mock:
        prepare(lab)
        proxy, port = lab.proxy(**mock.env)
        print(json.dumps(compare(lab, proxy, port, mock, args.samples), sort_keys=True))
