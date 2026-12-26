-- A receipt belongs to one delivery. Neither a page fetch nor a notification
-- changes it. All existing deliveries start queued, including G0 history.
ALTER TABLE deliveries
    ADD COLUMN state text NOT NULL DEFAULT 'queued'
        CHECK (state IN ('queued','received','read','done','declined','expired','revoked')),
    ADD COLUMN received_at timestamptz,
    ADD COLUMN read_at timestamptz,
    ADD COLUMN closed_at timestamptz;
CREATE INDEX deliveries_pending ON deliveries
    (workspace_id,group_id,agent_id,membership_epoch,seq) WHERE state IN ('queued','received','read');
CREATE INDEX thread_history ON messages (workspace_id,group_id,thread_id,created_at,message_id);

CREATE TABLE device_offsets (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    device_id text NOT NULL,
    view_id uuid NOT NULL,
    position bigint NOT NULL DEFAULT 0 CHECK (position >= 0),
    PRIMARY KEY (workspace_id,group_id,agent_id,membership_epoch,device_id,view_id),
    FOREIGN KEY (workspace_id,group_id,agent_id,membership_epoch) REFERENCES group_agents
);

-- Proof of a specific page, not of delivery state. A limited lifetime and a
-- per-device bound keep abandoned pages from becoming a second mailbox.
CREATE TABLE inbox_pages (
    cursor_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    device_id text NOT NULL,
    view_id uuid NOT NULL,
    task_id text,
    pending boolean NOT NULL,
    start_seq bigint NOT NULL CHECK (start_seq >= 0),
    end_seq bigint NOT NULL CHECK (end_seq > start_seq),
    delivery_ids uuid[] NOT NULL CHECK (cardinality(delivery_ids) BETWEEN 1 AND 50),
    expires_at timestamptz NOT NULL DEFAULT statement_timestamp() + interval '24 hours',
    FOREIGN KEY (workspace_id,group_id,agent_id,membership_epoch) REFERENCES group_agents,
    UNIQUE (workspace_id,group_id,agent_id,membership_epoch,device_id,view_id,start_seq,end_seq,delivery_ids)
);
CREATE INDEX inbox_page_expiry ON inbox_pages
    (workspace_id,group_id,agent_id,membership_epoch,device_id,expires_at DESC);

-- No implicit automation. Only a provisioner outside the proxy can install
-- an Owner-approved sender, bounded runtime(s) and hard limits for an epoch.
CREATE TABLE mail_automation (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    owner_id text NOT NULL,
    approval_id uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    policy_rev bigint NOT NULL CHECK (policy_rev > 0),
    sender_id text NOT NULL CHECK (sender_id <> agent_id),
    sender_epoch bigint NOT NULL,
    runtime_sessions uuid[] NOT NULL DEFAULT '{}'
        CHECK (cardinality(runtime_sessions) <= 8),
    tools_restricted boolean NOT NULL DEFAULT false,
    replay_safe boolean NOT NULL DEFAULT false,
    max_rounds integer NOT NULL CHECK (max_rounds BETWEEN 1 AND 8),
    hourly_calls integer NOT NULL CHECK (hourly_calls BETWEEN 1 AND 100),
    hourly_units integer NOT NULL CHECK (hourly_units BETWEEN 1 AND 1000000),
    units_per_call integer NOT NULL CHECK (units_per_call BETWEEN 1 AND 100000),
    expires_at timestamptz NOT NULL,
    stopped_at timestamptz,
    PRIMARY KEY (workspace_id,group_id,agent_id,membership_epoch),
    FOREIGN KEY (workspace_id,group_id,agent_id,membership_epoch) REFERENCES group_agents,
    FOREIGN KEY (workspace_id,group_id,sender_id,sender_epoch) REFERENCES group_agents,
    FOREIGN KEY (workspace_id,owner_id) REFERENCES people
);

CREATE TABLE mail_processing (
    delivery_id uuid PRIMARY KEY REFERENCES deliveries (delivery_id),
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    thread_id uuid NOT NULL,
    approval_id uuid NOT NULL,
    operation_id uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    holder_session uuid NOT NULL REFERENCES sessions (session_id),
    replay_safe boolean NOT NULL DEFAULT false,
    lease_epoch bigint NOT NULL DEFAULT 1 CHECK (lease_epoch > 0),
    expires_at timestamptz NOT NULL,
    outcome text NOT NULL DEFAULT 'leased' CHECK (outcome IN ('leased','answered','uncertain')),
    response_id uuid,
    FOREIGN KEY (workspace_id,group_id,thread_id,agent_id,membership_epoch) REFERENCES thread_members,
    FOREIGN KEY (workspace_id,group_id,thread_id,response_id) REFERENCES messages
        (workspace_id,group_id,thread_id,message_id),
    CHECK ((outcome='answered') = (response_id IS NOT NULL))
);
CREATE INDEX processing_rounds ON mail_processing
    (workspace_id,group_id,agent_id,membership_epoch,thread_id);

-- Account for real lease generations, not HTTP attempts. Reclaim never
-- changes operation_id; a retried request cannot debit the same epoch twice.
CREATE TABLE mail_attempts (
    operation_id uuid NOT NULL REFERENCES mail_processing (operation_id),
    lease_epoch bigint NOT NULL,
    charged_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    units integer NOT NULL CHECK (units > 0),
    PRIMARY KEY (operation_id,lease_epoch)
);
CREATE INDEX mail_attempt_window ON mail_attempts (charged_at,operation_id);
