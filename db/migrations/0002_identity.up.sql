-- Accounts, long-lived agents and group membership are different identities.
-- Existing bindings supply no evidence that anyone was an administrator.
CREATE TABLE people (
    workspace_id text NOT NULL,
    owner_id text NOT NULL,
    active boolean NOT NULL DEFAULT true,
    PRIMARY KEY (workspace_id, owner_id)
);
CREATE TABLE agents (
    workspace_id text NOT NULL,
    agent_id text NOT NULL,
    owner_id text NOT NULL,
    PRIMARY KEY (workspace_id, agent_id),
    UNIQUE (workspace_id, agent_id, owner_id),
    FOREIGN KEY (workspace_id, owner_id) REFERENCES people
);
CREATE TABLE collaboration_groups (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    policy_rev bigint NOT NULL DEFAULT 1 CHECK (policy_rev > 0),
    PRIMARY KEY (workspace_id, group_id)
);
CREATE TABLE group_members (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    owner_id text NOT NULL,
    owner_epoch bigint NOT NULL CHECK (owner_epoch > 0),
    member_id uuid NOT NULL DEFAULT gen_random_uuid() UNIQUE,
    role text NOT NULL DEFAULT 'member' CHECK (role IN ('owner','member')),
    active boolean NOT NULL DEFAULT true,
    PRIMARY KEY (workspace_id, group_id, owner_id, owner_epoch),
    FOREIGN KEY (workspace_id, group_id) REFERENCES collaboration_groups,
    FOREIGN KEY (workspace_id, owner_id) REFERENCES people
);
CREATE UNIQUE INDEX one_member ON group_members (workspace_id,group_id,owner_id) WHERE active;
CREATE UNIQUE INDEX one_group_owner ON group_members (workspace_id,group_id) WHERE active AND role='owner';

INSERT INTO people SELECT DISTINCT workspace_id,owner_id FROM group_agents;
INSERT INTO agents SELECT DISTINCT workspace_id,agent_id,owner_id FROM group_agents;
INSERT INTO collaboration_groups SELECT DISTINCT workspace_id,group_id FROM group_agents;
INSERT INTO group_members (workspace_id,group_id,owner_id,owner_epoch,active)
    SELECT workspace_id,group_id,owner_id,1,bool_or(active) FROM group_agents GROUP BY 1,2,3;
ALTER TABLE group_agents
    ADD COLUMN owner_epoch bigint NOT NULL DEFAULT 1,
    ADD FOREIGN KEY (workspace_id,agent_id,owner_id) REFERENCES agents (workspace_id,agent_id,owner_id),
    ADD FOREIGN KEY (workspace_id,group_id,owner_id,owner_epoch) REFERENCES group_members;
ALTER TABLE items ADD COLUMN suspended_at timestamptz;

-- Only the local lab issuer provisions proofs. They can start an owner login
-- but are not accepted as a login or an agent session.
CREATE TABLE login_proofs (
    token_hash bytea PRIMARY KEY CHECK (octet_length(token_hash)=32),
    workspace_id text NOT NULL,
    owner_id text NOT NULL,
    expires_at timestamptz NOT NULL,
    FOREIGN KEY (workspace_id,owner_id) REFERENCES people
);
CREATE TABLE owner_logins (
    workspace_id text NOT NULL,
    owner_id text NOT NULL,
    login_id uuid NOT NULL DEFAULT gen_random_uuid(),
    device_id text NOT NULL,
    token_hash bytea UNIQUE NOT NULL CHECK (octet_length(token_hash)=32),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    PRIMARY KEY (workspace_id,login_id),
    FOREIGN KEY (workspace_id,owner_id) REFERENCES people
);
ALTER TABLE sessions
    ADD COLUMN session_id uuid NOT NULL DEFAULT gen_random_uuid() UNIQUE,
    -- The pre-provisioned G0 lab fixtures have no issuing login.
    ADD COLUMN login_id uuid,
    ADD FOREIGN KEY (workspace_id,login_id) REFERENCES owner_logins;
CREATE INDEX sessions_by_login ON sessions (workspace_id,login_id) WHERE revoked_at IS NULL;
CREATE INDEX sessions_by_binding ON sessions (workspace_id,group_id,agent_id,membership_epoch)
    WHERE revoked_at IS NULL;

CREATE TABLE invitations (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    invitation_id uuid NOT NULL DEFAULT gen_random_uuid(),
    user_id text NOT NULL,
    invited_by text NOT NULL,
    expires_at timestamptz NOT NULL DEFAULT now() + interval '1 day',
    closed_at timestamptz,
    PRIMARY KEY (workspace_id,group_id,invitation_id),
    CHECK (user_id <> invited_by),
    FOREIGN KEY (workspace_id,group_id) REFERENCES collaboration_groups,
    FOREIGN KEY (workspace_id,user_id) REFERENCES people,
    FOREIGN KEY (workspace_id,invited_by) REFERENCES people
);
CREATE UNIQUE INDEX pending_invite ON invitations (workspace_id,user_id,group_id) WHERE closed_at IS NULL;

-- An owner command has no agent scope until *after* join. Keep this control
-- stream separate from the recipient's mailbox and never serialize a secret.
CREATE TABLE identity_events (
    workspace_id text NOT NULL,
    owner_id text NOT NULL,
    action text NOT NULL,
    key_hash bytea NOT NULL CHECK (octet_length(key_hash)=32),
    request_hash bytea NOT NULL CHECK (octet_length(request_hash)=32),
    request_id uuid NOT NULL UNIQUE,
    result jsonb NOT NULL CHECK (jsonb_typeof(result)='object' AND NOT (result ? 'token')),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (workspace_id,owner_id,action,key_hash),
    FOREIGN KEY (workspace_id,owner_id) REFERENCES people
);

-- Append-only, metadata-only fences. No FK back to mutable rows: replay is
-- possible before restoring an older snapshot of a group, login or session.
CREATE TABLE revocation_log (
    workspace_id text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('login','session','member','binding')),
    subject_id uuid NOT NULL,
    group_id text,
    policy_rev bigint,
    request_id uuid NOT NULL,
    revoked_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (workspace_id,kind,subject_id),
    CHECK ((kind IN ('binding','member')) = (group_id IS NOT NULL)),
    CHECK ((group_id IS NULL) = (policy_rev IS NULL))
);

-- One effective scope for discovery, delivery, replay and every page of a
-- live subscription. A restored active=true flag cannot undo a revocation.
CREATE VIEW current_members WITH (security_invoker=true) AS
    SELECT m.* FROM group_members m WHERE m.active
      AND EXISTS (SELECT FROM people p WHERE (p.workspace_id,p.owner_id)=(m.workspace_id,m.owner_id) AND p.active)
      AND NOT EXISTS (SELECT FROM revocation_log r WHERE r.workspace_id=m.workspace_id
                        AND r.kind='member' AND r.subject_id=m.member_id);
CREATE VIEW current_bindings WITH (security_invoker=true) AS
    SELECT a.* FROM group_agents a WHERE a.active
      AND EXISTS (SELECT FROM current_members m WHERE
             (m.workspace_id,m.group_id,m.owner_id,m.owner_epoch)=(a.workspace_id,a.group_id,a.owner_id,a.owner_epoch))
      AND NOT EXISTS (SELECT FROM revocation_log r WHERE r.workspace_id=a.workspace_id
                        AND r.kind='binding' AND r.subject_id=a.view_id);
CREATE VIEW current_logins WITH (security_invoker=true) AS
    SELECT l.* FROM owner_logins l WHERE l.revoked_at IS NULL AND l.expires_at>clock_timestamp()
      AND EXISTS (SELECT FROM people p WHERE (p.workspace_id,p.owner_id)=(l.workspace_id,l.owner_id) AND p.active)
      AND NOT EXISTS (SELECT FROM revocation_log r WHERE r.workspace_id=l.workspace_id
                        AND r.kind='login' AND r.subject_id=l.login_id);
CREATE VIEW current_sessions WITH (security_invoker=true) AS
    SELECT s.* FROM sessions s WHERE s.revoked_at IS NULL AND s.expires_at>clock_timestamp()
      AND NOT EXISTS (SELECT FROM revocation_log r WHERE r.workspace_id=s.workspace_id
                        AND r.kind='session' AND r.subject_id=s.session_id)
      AND (s.login_id IS NULL OR EXISTS (
          SELECT FROM current_logins l JOIN agents a USING (workspace_id,owner_id)
           WHERE l.workspace_id=s.workspace_id AND l.login_id=s.login_id AND a.agent_id=s.agent_id));
