-- A request selects one of the applicant's agents. Approval pins that
-- binding's epoch; a later rejoin cannot satisfy an old device approval.
CREATE TABLE team_join_requests (
    request_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    owner_id text NOT NULL,
    agent_id text NOT NULL,
    state text NOT NULL DEFAULT 'pending' CHECK (state IN ('pending','joined','denied')),
    membership_epoch bigint,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((state='joined') = (membership_epoch IS NOT NULL)),
    FOREIGN KEY (workspace_id,group_id) REFERENCES collaboration_groups,
    FOREIGN KEY (workspace_id,agent_id,owner_id) REFERENCES agents (workspace_id,agent_id,owner_id),
    FOREIGN KEY (workspace_id,group_id,agent_id,membership_epoch) REFERENCES group_agents
);
CREATE UNIQUE INDEX one_team_application ON team_join_requests (workspace_id,group_id,owner_id)
    WHERE state='pending';

-- The target does not exist yet. The UUID identifies the grant, but cannot
-- authorize anything without a current session of this exact Owner + agent.
CREATE TABLE group_creation_grants (
    grant_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id text NOT NULL,
    owner_id text NOT NULL,
    agent_id text NOT NULL,
    group_id text NOT NULL CHECK (lower(group_id) NOT IN ('admin','admins','fde-support')),
    expires_at timestamptz NOT NULL,
    FOREIGN KEY (workspace_id,agent_id,owner_id) REFERENCES agents (workspace_id,agent_id,owner_id)
);
CREATE INDEX group_creation_by_owner ON group_creation_grants (workspace_id,owner_id,expires_at DESC);

-- Revocation and use compete for the same append-only slot. Neither a
-- replay nor a second proxy can turn a closed grant back into a live one.
CREATE TABLE group_grant_closures (
    grant_id uuid PRIMARY KEY REFERENCES group_creation_grants,
    outcome text NOT NULL CHECK (outcome IN ('consumed','revoked')),
    request_id uuid NOT NULL UNIQUE,
    closed_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

ALTER TABLE team_join_requests ENABLE ROW LEVEL SECURITY;
ALTER TABLE group_creation_grants ENABLE ROW LEVEL SECURITY;
ALTER TABLE group_grant_closures ENABLE ROW LEVEL SECURITY;
