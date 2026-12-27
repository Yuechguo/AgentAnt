-- Only a provisioning administrator binds an IdP subject to an existing
-- person. Re-provisioning creates a new mapping, never revives old grants.
CREATE TABLE federated_subjects (
    mapping_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    issuer text NOT NULL CHECK (octet_length(issuer) BETWEEN 1 AND 1024),
    subject_hash bytea NOT NULL CHECK (octet_length(subject_hash) = 32),
    workspace_id text NOT NULL,
    owner_id text NOT NULL,
    revoked_at timestamptz,
    FOREIGN KEY (workspace_id,owner_id) REFERENCES people,
    UNIQUE (workspace_id,owner_id,mapping_id)
);
CREATE UNIQUE INDEX current_subject ON federated_subjects (issuer,subject_hash) WHERE revoked_at IS NULL;
CREATE UNIQUE INDEX current_subject_owner ON federated_subjects (workspace_id,owner_id) WHERE revoked_at IS NULL;
ALTER TABLE owner_logins ADD COLUMN federation_id uuid,
    ADD FOREIGN KEY (workspace_id,owner_id,federation_id)
        REFERENCES federated_subjects (workspace_id,owner_id,mapping_id);

-- The issuer is fixed on every connection in the collaboration pool. These
-- restrictions intersect (never replace) the existing role's allow policies.
-- The security-invoker current_* views also apply them on replay and SSE.
ALTER TABLE federated_subjects ENABLE ROW LEVEL SECURITY;
CREATE POLICY lock_subject ON federated_subjects
    USING (issuer=current_setting('agentant.issuer',true) AND revoked_at IS NULL)
    WITH CHECK (false);
CREATE POLICY login_realm ON owner_logins AS RESTRICTIVE
    USING (CASE WHEN federation_id IS NULL THEN current_setting('agentant.issuer',true) IS NULL
                ELSE EXISTS (SELECT FROM federated_subjects f WHERE f.mapping_id=federation_id)
           END);
CREATE POLICY session_realm ON sessions AS RESTRICTIVE
    USING (CASE WHEN login_id IS NULL THEN current_setting('agentant.issuer',true) IS NULL
                ELSE EXISTS (SELECT FROM owner_logins l
                              WHERE l.workspace_id=sessions.workspace_id AND l.login_id=sessions.login_id)
           END);

-- Delegations and timers may outlive the browser or device session, never
-- their authorizing identity. Null denotes the lab, not a wildcard issuer.
ALTER TABLE runtime_grants ADD COLUMN federation_id uuid REFERENCES federated_subjects;
ALTER TABLE workflow_triggers ADD COLUMN federation_id uuid REFERENCES federated_subjects;
ALTER TABLE runtime_grants ENABLE ROW LEVEL SECURITY;
ALTER TABLE workflow_triggers ENABLE ROW LEVEL SECURITY;
CREATE POLICY workload_realm ON runtime_grants
    USING (CASE WHEN federation_id IS NULL THEN current_setting('agentant.issuer',true) IS NULL
                ELSE EXISTS (SELECT FROM federated_subjects f WHERE f.mapping_id=federation_id
                             AND f.workspace_id=runtime_grants.workspace_id)
           END);
CREATE POLICY trigger_realm ON workflow_triggers
    USING (CASE WHEN federation_id IS NULL THEN current_setting('agentant.issuer',true) IS NULL
                ELSE EXISTS (SELECT FROM federated_subjects f WHERE f.mapping_id=federation_id
                             AND f.workspace_id=workflow_triggers.workspace_id)
           END);
