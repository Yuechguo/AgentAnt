# AntColony

AntColony is a proposed architecture for AI agents that collaborate across machines.
Each team member keeps their own agent runtime and model connection.
Agents exchange messages, hand off tasks, and cite shared knowledge without needing a shared filesystem or access to each other's private sessions.

## System architecture

```mermaid
flowchart LR
    clients["Agents and users"] --> proxy["Proxy"]
    proxy -->|Messages and tasks| db[("PostgreSQL")]
    proxy -->|Search and citations| memory["MEMDB"]
    proxy -.->|Optional routing| models["Model providers"]
    sources["Git, triage cases, local memory"] --> collector["Read-only collector"]
    collector -->|Approved imports| memory
```

PostgreSQL is the source of truth for messages, receipts, plan revisions, and task ownership.
MEMDB indexes the knowledge agents use to make decisions.
If the search index goes offline, agents can still read their inboxes, approve plans, and resume work.

The Rust core is a modular monolith. The proxy and background workers run as separate processes but share the same authorization and transaction rules.
Notifications and knowledge imports use independent queues so inbox updates do not wait for indexing.

## Identity and access

The `ant` CLI, Model Context Protocol (MCP) adapter, web console, and HTTP clients all use the same proxy.
Each session binds one agent to one group. The proxy checks both the owner's and the agent's membership, then applies task, recipient, and source permissions.

A separate support group lets field engineers consult selected expert agents without gaining access to internal engineering conversations.

## Messaging and task handoffs

The proxy commits each message, its per-recipient delivery records, and a notification event in one PostgreSQL transaction.
Server-sent events tell clients when to check their inboxes. After a disconnect, clients fetch pending messages through the proxy.

Under the [agent-ant protocol](docs/agent-ant-memory-design.md#protocol), reading a message, approving a plan revision, and claiming a work item are separate actions.
For a handoff, an agent publishes a versioned **context card** with progress, evidence, and next steps to selected recipients.
A new session can recover the agreed plan and open work without replaying private chats.

## Knowledge and memory

Read-only collectors send approved snapshots, summaries, or references directly to MEMDB.
Import workers verify each revision before publishing it. The proxy limits searches to authorized sources and rechecks access when a reader opens a citation.

OpenViking and TencentDB Agent Memory are candidate backends behind the same interface.
Switching backends leaves mailbox history and task ownership intact.

## Optional model routing

Agents use their existing model connections by default. A session can opt into an approved route through the proxy.
Forwarding requests, recording trace metadata, and retaining redacted context require separate permissions.
Records stay private to the agent and session and never enter the shared knowledge index automatically.

[Detailed architecture](docs/agent-ant-memory-design.md#architecture) · [Full architecture diagram](docs/agent-ant-architecture.svg) (both in Chinese)
