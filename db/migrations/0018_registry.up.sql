-- The service UUID, not a provider name or a floating version, is the
-- address retained by a workflow. Only presence and withdrawal can change.
CREATE TABLE registry_services (
    workspace_id text NOT NULL, group_id text NOT NULL,
    service_id uuid NOT NULL DEFAULT gen_random_uuid(),
    agent_id text NOT NULL, membership_epoch bigint NOT NULL,
    role text,
    capability text NOT NULL, version text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('knowledge','skill','dataset','tool','model','compute','expertise')),
    mode text NOT NULL CHECK (mode IN ('interactive','autonomous','delegated')),
    description text NOT NULL CHECK (octet_length(description) BETWEEN 1 AND 2048),
    input_schema jsonb NOT NULL CHECK (jsonb_typeof(input_schema)='object' AND input_schema<>'{}'),
    output_schema jsonb NOT NULL CHECK (jsonb_typeof(output_schema)='object' AND output_schema<>'{}'),
    hourly_limit integer NOT NULL CHECK (hourly_limit BETWEEN 1 AND 10000),
    replay_safe boolean NOT NULL,
    asset jsonb CHECK (jsonb_typeof(asset)='object' AND asset ?& ARRAY['source_id','asset_id','version']),
    group_discovery boolean NOT NULL,
    heartbeat_at timestamptz,
    accepting boolean NOT NULL DEFAULT true,
    load integer NOT NULL DEFAULT 0 CHECK (load BETWEEN 0 AND 100),
    withdrawn_at timestamptz,
    PRIMARY KEY (workspace_id,group_id,service_id),
    FOREIGN KEY (workspace_id,group_id,agent_id,membership_epoch) REFERENCES group_agents
);
CREATE UNIQUE INDEX registry_active_version
    ON registry_services (workspace_id,group_id,capability,version,agent_id,membership_epoch)
    WHERE withdrawn_at IS NULL;

-- Initial allowlists and subsequently requested grants have the same epoch
-- fence. A revoked grant is a tombstone: it cannot revive an old workflow.
CREATE TABLE registry_access (
    workspace_id text NOT NULL, group_id text NOT NULL,
    request_id uuid NOT NULL DEFAULT gen_random_uuid(),
    service_id uuid NOT NULL,
    requester_id text NOT NULL, requester_epoch bigint NOT NULL,
    permission text NOT NULL CHECK (permission IN ('discover','read','invoke')),
    initial boolean NOT NULL DEFAULT false,
    status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','approved','denied','revoked')),
    CHECK (initial OR permission<>'discover'),
    CHECK (NOT initial OR status IN ('approved','revoked')),
    PRIMARY KEY (workspace_id,group_id,request_id),
    FOREIGN KEY (workspace_id,group_id,service_id) REFERENCES registry_services,
    FOREIGN KEY (workspace_id,group_id,requester_id,requester_epoch) REFERENCES group_agents
);
CREATE UNIQUE INDEX registry_one_grant
    ON registry_access (workspace_id,group_id,service_id,requester_id,requester_epoch,permission)
    WHERE status<>'denied';

-- One bounded counter per revision, shared across callers and proxy replicas.
CREATE TABLE registry_quota (
    workspace_id text NOT NULL, group_id text NOT NULL, service_id uuid NOT NULL,
    window_start timestamptz NOT NULL,
    used integer NOT NULL CHECK (used BETWEEN 1 AND 10000),
    PRIMARY KEY (workspace_id,group_id,service_id),
    FOREIGN KEY (workspace_id,group_id,service_id) REFERENCES registry_services
);

-- A projection per *current* viewing principal. Never expand task-scoped
-- material into the group directory. Check the provider as well as the
-- viewer, even when the latter is only looking up a name.
CREATE VIEW live_registry WITH (security_invoker=true) AS
    SELECT s.*,m.agent_id AS viewer_id,m.membership_epoch AS viewer_epoch,
           coalesce(s.heartbeat_at>statement_timestamp()-interval '60 seconds',false) AS online,
           (m.agent_id=s.agent_id OR 'read'=ANY(g.permissions)) AS can_read,
           (m.agent_id<>s.agent_id AND 'invoke'=ANY(g.permissions)) AS can_invoke
      FROM registry_services s
      JOIN current_bindings p USING (workspace_id,group_id,agent_id,membership_epoch)
      JOIN current_bindings m USING (workspace_id,group_id)
      CROSS JOIN LATERAL (
          SELECT ARRAY(SELECT r.permission FROM registry_access r
                        WHERE (r.workspace_id,r.group_id,r.service_id,r.requester_id,r.requester_epoch)
                            = (s.workspace_id,s.group_id,s.service_id,m.agent_id,m.membership_epoch)
                          AND r.status='approved') AS permissions
      ) g
     WHERE s.withdrawn_at IS NULL
       AND (s.group_discovery OR m.agent_id=s.agent_id OR 'discover'=ANY(g.permissions))
       AND (s.asset IS NULL OR NOT EXISTS (
           SELECT FROM (VALUES (s.agent_id,s.membership_epoch),(m.agent_id,m.membership_epoch)) r(id,epoch)
            WHERE NOT EXISTS (
                SELECT FROM visible_assets v
                 WHERE (v.workspace_id,v.group_id,v.agent_id,v.membership_epoch)
                     = (s.workspace_id,s.group_id,r.id,r.epoch)
                   AND (v.source_id,v.asset_id,v.version)
                     = (s.asset->>'source_id',s.asset->>'asset_id',s.asset->>'version')
                   AND v.task_id IS NULL
            )
       ));
