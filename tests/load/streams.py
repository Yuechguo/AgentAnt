"""Bounded loopback HTTP/1.1 SSE readers. One event loop, not 201 threads."""

import asyncio
from contextlib import suppress
import json
import socket
from uuid import UUID

from tests.ha.local import EVENTS, require
from tests.load.measure import now_us


async def parallel(calls):
    async with asyncio.TaskGroup() as tasks:
        for call in calls:
            tasks.create_task(call)


async def frames(reader, chunked):
    # Hyper can split a frame over chunks or combine frames. Connection: close
    # does not guarantee that transfer-encoding is absent.
    buffer = b""
    while True:
        async with asyncio.timeout(35):  # Axum's idle keepalive is 15s
            if chunked:
                length = int((await reader.readline()).partition(b";")[0].strip(), 16)
                require(0 < length <= 65536, "closed or oversized SSE chunk")
                block = await reader.readexactly(length)
                require(await reader.readexactly(2) == b"\r\n", "bad SSE chunk framing")
            else:
                block = await reader.read(4096)
                require(block, "unexpected SSE EOF")
        buffer = (buffer + block).replace(b"\r\n", b"\n")
        while b"\n\n" in buffer:
            frame, buffer = buffer.split(b"\n\n", 1)
            require(len(frame) <= 1024, "oversized SSE frame")
            if frame.startswith(b":") and b"\n" not in frame:
                continue  # only a keepalive, never a retry/resync control frame
            yield frame
        require(len(buffer) <= 1024, "unterminated SSE frame")


class Stream:
    def __init__(self, agent, alias):
        self.agent = agent
        self.alias = alias
        self.history = {}  # position -> (canonical event ID, first arrival)
        self.last = None
        self.port = None
        self.highest = 0
        self.duplicates = 0
        self.task = None
        self.writer = None

    def observe(self, frame, arrived):
        lines = frame.splitlines()
        require(len(lines) == 2 and lines[0].startswith(b"id: ") and lines[1].startswith(b"data: "),
                "unexpected SSE control or payload")
        ident = str(UUID(lines[0][4:].decode()))
        hint = json.loads(lines[1][6:])
        pos = hint["position"]
        require(type(pos) is int and pos > 0 and type(hint.get("schema_version")) is int and hint == {
            "position": pos, "event_id": ident, "schema_version": 1, "type": "inbox.updated",
        }, "non-minimal or invalid hint")
        if pos in self.history:
            require(self.history[pos][0] == ident, "event identity changed on replay")
            self.duplicates += 1
            return
        require(pos > self.highest, "out-of-order SSE position")
        self.history[pos] = ident, arrived
        self.highest = pos
        self.last = ident

    async def open(self, tasks, port, token, slow_gate=None):
        async with asyncio.timeout(12):
            reader, writer = await asyncio.open_connection("127.0.0.1", port, limit=16384)
            try:
                if slow_gate is not None:
                    writer.get_extra_info("socket").setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 1024)
                resume = f"Last-Event-ID: {self.last}\r\n" if self.last else ""
                writer.write((f"GET {EVENTS} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n"
                              f"Authorization: Bearer {token}\r\n{resume}Connection: close\r\n\r\n").encode())
                await writer.drain()
                headers = (await reader.readuntil(b"\r\n\r\n")).lower()
                require(headers.startswith(b"http/1.1 200 ") and b"text/event-stream" in headers,
                        "SSE subscription unavailable")
                # Credential rotation connects first, then retires the previous
                # transport. Overlapping events are de-duplicated, never summed.
                await self.close()
                if slow_gate is not None:
                    writer.transport.pause_reading()
                self.port = port
                self.writer = writer
                self.task = tasks.create_task(self.consume(reader, writer, headers, slow_gate))
            except BaseException:
                writer.close()
                raise

    async def consume(self, reader, writer, headers, slow_gate):
        if slow_gate is not None:
            await slow_gate.wait()
            writer.transport.resume_reading()
        async for frame in frames(reader, b"transfer-encoding: chunked" in headers):
            self.observe(frame, now_us())

    async def close(self):
        if self.writer is None:
            return
        self.writer.close()
        self.task.cancel()
        with suppress(asyncio.CancelledError):
            await self.task
        with suppress(ConnectionError):
            await asyncio.wait_for(self.writer.wait_closed(), timeout=2)
        self.writer = self.task = None
