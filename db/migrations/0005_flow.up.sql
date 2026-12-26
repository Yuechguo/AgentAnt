-- A support desk is a separately provisioned scope. Possession of a
-- membership in this scope must not enable ordinary collaboration APIs.
CREATE TABLE support_groups (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    PRIMARY KEY (workspace_id,group_id),
    FOREIGN KEY (workspace_id,group_id) REFERENCES collaboration_groups
);

-- Idempotency for operations added after the v1 mail/claim protocol.
-- No payloads, bearer values or untrusted free text are audit attributes.
CREATE TABLE action_receipts (
    request_id uuid PRIMARY KEY,
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    operation text NOT NULL,
    target_hash bytea NOT NULL CHECK (octet_length(target_hash)=32),
    key_hash bytea NOT NULL CHECK (octet_length(key_hash)=32),
    request_hash bytea NOT NULL CHECK (octet_length(request_hash)=32),
    retry_until timestamptz NOT NULL DEFAULT now()+interval '24 hours',
    result jsonb CHECK (jsonb_typeof(result)='object'
                       AND NOT (result ?| ARRAY['token','body','content','secret','authorization'])),
    FOREIGN KEY (workspace_id,group_id,agent_id,membership_epoch) REFERENCES group_agents,
    UNIQUE (workspace_id,group_id,agent_id,membership_epoch,operation,target_hash,key_hash)
);
CREATE INDEX audit_lookup ON audit_events (workspace_id,group_id,agent_id,membership_epoch,created_at DESC);
ALTER TABLE messages
    ADD COLUMN asset_refs jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(asset_refs)='array'),
    ADD COLUMN context_refs jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(context_refs)='array');
