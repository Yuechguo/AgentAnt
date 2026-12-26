-- A binding is immutable for one membership period. Rejoining creates a new
-- epoch, inbox, event position, session and idempotency scope.
CREATE TABLE group_agents (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL CHECK (membership_epoch > 0),
    owner_id text NOT NULL,
    active boolean NOT NULL DEFAULT true,
    view_id uuid NOT NULL DEFAULT gen_random_uuid() UNIQUE,
    PRIMARY KEY (workspace_id, group_id, agent_id, membership_epoch)
);
CREATE UNIQUE INDEX active_binding ON group_agents (workspace_id, group_id, agent_id) WHERE active;

CREATE TABLE sessions (
    token_hash bytea PRIMARY KEY CHECK (octet_length(token_hash) = 32),
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    FOREIGN KEY (workspace_id, group_id, agent_id, membership_epoch) REFERENCES group_agents
);

-- In G0 the approved plan and eligible participants are provisioned fixtures.
-- Neither a message nor an inbox acknowledgment can manufacture an agreement.
CREATE TABLE task_agents (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    task_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    can_claim boolean NOT NULL DEFAULT false,
    agreed_plan_rev text,
    PRIMARY KEY (workspace_id, group_id, task_id, agent_id, membership_epoch),
    FOREIGN KEY (workspace_id, group_id, agent_id, membership_epoch) REFERENCES group_agents
);

CREATE TABLE items (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    task_id text NOT NULL,
    item_id text NOT NULL,
    plan_rev text NOT NULL,
    item_version bigint NOT NULL DEFAULT 1 CHECK (item_version > 0),
    assignment_epoch bigint NOT NULL DEFAULT 0 CHECK (assignment_epoch >= 0),
    assignee_id text,
    assignee_epoch bigint,
    PRIMARY KEY (workspace_id, group_id, task_id, item_id),
    CHECK ((assignee_id IS NULL) = (assignee_epoch IS NULL)),
    FOREIGN KEY (workspace_id, group_id, task_id, assignee_id, assignee_epoch) REFERENCES task_agents
);

CREATE TABLE command_receipts (
    receipt_id uuid PRIMARY KEY,
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    operation text NOT NULL CHECK (operation IN ('send_message', 'claim_item')),
    target text NOT NULL,
    key_hash bytea NOT NULL CHECK (octet_length(key_hash) = 32),
    request_hash bytea NOT NULL CHECK (octet_length(request_hash) = 32),
    -- NULL only while the creating transaction is in progress.
    result jsonb,
    retry_until timestamptz NOT NULL DEFAULT now() + interval '24 hours',
    expires_at timestamptz NOT NULL DEFAULT now() + interval '7 days',
    CHECK (expires_at >= retry_until),
    UNIQUE (workspace_id, group_id, agent_id, membership_epoch, operation, target, key_hash),
    FOREIGN KEY (workspace_id, group_id, agent_id, membership_epoch) REFERENCES group_agents
);
CREATE INDEX receipt_expiry ON command_receipts (expires_at);

CREATE TABLE messages (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    message_id uuid NOT NULL,
    thread_id uuid NOT NULL,
    from_agent_id text NOT NULL,
    from_epoch bigint NOT NULL,
    key_hash bytea NOT NULL,
    kind text NOT NULL CHECK (kind IN ('info', 'question', 'ack', 'answer', 'note')),
    body text NOT NULL CHECK (octet_length(body) BETWEEN 1 AND 65536),
    reply_to uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (workspace_id, group_id, message_id),
    UNIQUE (workspace_id, group_id, thread_id, message_id),
    -- This protection survives expiry of the short-lived command receipt.
    UNIQUE (workspace_id, group_id, from_agent_id, from_epoch, key_hash),
    FOREIGN KEY (workspace_id, group_id, from_agent_id, from_epoch) REFERENCES group_agents,
    FOREIGN KEY (workspace_id, group_id, thread_id, reply_to)
        REFERENCES messages (workspace_id, group_id, thread_id, message_id)
);

-- Row locks serialize positions for one recipient, not the entire service.
CREATE TABLE inbox_heads (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    last_seq bigint NOT NULL DEFAULT 0 CHECK (last_seq >= 0),
    last_position bigint NOT NULL DEFAULT 0 CHECK (last_position >= 0),
    PRIMARY KEY (workspace_id, group_id, agent_id, membership_epoch),
    FOREIGN KEY (workspace_id, group_id, agent_id, membership_epoch) REFERENCES group_agents
);

CREATE TABLE deliveries (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    message_id uuid NOT NULL,
    delivery_id uuid NOT NULL DEFAULT gen_random_uuid() UNIQUE,
    seq bigint NOT NULL CHECK (seq > 0),
    PRIMARY KEY (workspace_id, group_id, agent_id, membership_epoch, seq),
    UNIQUE (workspace_id, group_id, agent_id, membership_epoch, message_id),
    FOREIGN KEY (workspace_id, group_id, agent_id, membership_epoch) REFERENCES group_agents,
    FOREIGN KEY (workspace_id, group_id, message_id) REFERENCES messages
);

-- No body, request, credential, private path or free-form payload in these tables.
CREATE TABLE audit_events (
    audit_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    request_id uuid NOT NULL UNIQUE,
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    operation text NOT NULL,
    target text NOT NULL,
    object_id text NOT NULL,
    item_version bigint,
    assignment_epoch bigint,
    created_at timestamptz NOT NULL DEFAULT now(),
    CHECK ((item_version IS NULL) = (assignment_epoch IS NULL)),
    FOREIGN KEY (workspace_id, group_id, agent_id, membership_epoch) REFERENCES group_agents
);

CREATE TABLE event_outbox (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    position bigint NOT NULL CHECK (position > 0),
    event_id uuid NOT NULL DEFAULT gen_random_uuid() UNIQUE,
    request_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN ('inbox.updated', 'item.claimed')),
    schema_version integer NOT NULL DEFAULT 1,
    created_at timestamptz NOT NULL DEFAULT now(),
    hinted_at timestamptz,
    PRIMARY KEY (workspace_id, group_id, agent_id, membership_epoch, position),
    FOREIGN KEY (workspace_id, group_id, agent_id, membership_epoch) REFERENCES group_agents
);
CREATE INDEX unsent_hints ON event_outbox (created_at) WHERE hinted_at IS NULL;
