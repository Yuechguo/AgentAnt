-- A readable internal pin is NOT permission to declassify it. Only a
-- separately provisioned source owner can approve an independent edition
-- for this particular support group. The proxy cannot grant this authority.
CREATE TABLE triage_publishers (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    origin_group_id text NOT NULL CHECK (origin_group_id <> group_id),
    source_id text NOT NULL CHECK (source_id <> 'triage-fde'),
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    enabled boolean NOT NULL DEFAULT true,
    PRIMARY KEY (workspace_id,group_id,origin_group_id,source_id,agent_id,membership_epoch),
    FOREIGN KEY (workspace_id,group_id) REFERENCES support_groups,
    FOREIGN KEY (workspace_id,origin_group_id,source_id) REFERENCES source_catalog,
    FOREIGN KEY (workspace_id,origin_group_id,agent_id,membership_epoch) REFERENCES group_agents
);

CREATE TABLE triage_releases (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    release_id uuid NOT NULL DEFAULT gen_random_uuid(),
    origin_group_id text NOT NULL,
    source_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    asset_id text NOT NULL,
    version text NOT NULL,
    binding_id uuid NOT NULL,
    run_id uuid NOT NULL,
    digest text NOT NULL,
    public_case jsonb NOT NULL CHECK (jsonb_typeof(public_case)='object'
        AND public_case #>> '{evidence,source_id}' = 'triage-fde'),
    case_id text GENERATED ALWAYS AS (public_case #>> '{evidence,asset_id}') STORED NOT NULL,
    revision text GENERATED ALWAYS AS (public_case #>> '{evidence,version}') STORED NOT NULL,
    expires_at timestamptz NOT NULL,
    stopped_at timestamptz,
    PRIMARY KEY (workspace_id,group_id,release_id),
    UNIQUE (workspace_id,group_id,case_id,revision),
    CHECK (case_id <> asset_id),
    FOREIGN KEY (workspace_id,group_id,origin_group_id,source_id,agent_id,membership_epoch)
        REFERENCES triage_publishers
);
CREATE UNIQUE INDEX one_live_edition ON triage_releases (workspace_id,group_id,case_id)
    WHERE stopped_at IS NULL;

CREATE TABLE triage_readers (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    release_id uuid NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    PRIMARY KEY (workspace_id,group_id,release_id,agent_id,membership_epoch),
    FOREIGN KEY (workspace_id,group_id,release_id) REFERENCES triage_releases,
    FOREIGN KEY (workspace_id,group_id,agent_id,membership_epoch) REFERENCES group_agents
);

-- Never project internal identifiers, paths, excerpts or digests to support.
-- Reimporting even the same pin in another run requires a new approval.
CREATE VIEW live_triage_releases WITH (security_invoker=true) AS
    SELECT r.workspace_id,r.group_id,r.release_id,r.case_id,r.revision,r.public_case
      FROM triage_releases r
      JOIN triage_publishers p USING (workspace_id,group_id,origin_group_id,source_id,agent_id,membership_epoch)
     WHERE p.enabled AND r.stopped_at IS NULL AND r.expires_at>clock_timestamp()
       AND EXISTS (
           SELECT FROM readable_assets a JOIN source_bindings b ON b.binding_id=a.binding_id
             JOIN source_catalog c ON (c.workspace_id,c.group_id,c.source_id)=(a.workspace_id,a.group_id,a.source_id)
             JOIN current_bindings o ON (o.workspace_id,o.group_id,o.agent_id,o.membership_epoch)
                 = (a.workspace_id,a.group_id,a.agent_id,a.membership_epoch)
            WHERE (a.workspace_id,a.group_id,a.agent_id,a.membership_epoch,a.source_id,a.asset_id,
                   a.version,a.binding_id,a.run_id,a.digest) =
                  (r.workspace_id,r.origin_group_id,r.agent_id,r.membership_epoch,r.source_id,r.asset_id,
                   r.version,r.binding_id,r.run_id,r.digest)
              AND c.owner_id=o.owner_id AND b.task_id IS NULL AND a.kind<>'skill'
       );

-- Administrative approval and opt-in by the expert are different grants.
-- A new opening gets a new id: old questions never become readable again.
CREATE TABLE expert_policies (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    policy_id uuid NOT NULL DEFAULT gen_random_uuid(),
    admin_id text NOT NULL,
    admin_epoch bigint NOT NULL,
    expert_id text NOT NULL,
    expert_epoch bigint NOT NULL,
    service text NOT NULL CHECK (octet_length(service) BETWEEN 1 AND 128),
    scope text NOT NULL CHECK (octet_length(scope) BETWEEN 1 AND 512),
    dataset text NOT NULL CHECK (dataset='triage-fde'),
    quota integer NOT NULL CHECK (quota BETWEEN 1 AND 25),
    ttl_seconds integer NOT NULL CHECK (ttl_seconds BETWEEN 1 AND 604800),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    PRIMARY KEY (workspace_id,group_id,policy_id),
    FOREIGN KEY (workspace_id,group_id) REFERENCES support_groups,
    FOREIGN KEY (workspace_id,group_id,admin_id,admin_epoch) REFERENCES group_agents,
    FOREIGN KEY (workspace_id,group_id,expert_id,expert_epoch) REFERENCES group_agents
);
CREATE UNIQUE INDEX one_expert_policy ON expert_policies (workspace_id,group_id,expert_id,expert_epoch)
    WHERE revoked_at IS NULL;

CREATE TABLE expert_requesters (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    policy_id uuid NOT NULL,
    requester_id text NOT NULL,
    requester_epoch bigint NOT NULL,
    PRIMARY KEY (workspace_id,group_id,policy_id,requester_id,requester_epoch),
    FOREIGN KEY (workspace_id,group_id,policy_id) REFERENCES expert_policies,
    FOREIGN KEY (workspace_id,group_id,requester_id,requester_epoch) REFERENCES group_agents
);

CREATE TABLE expert_exposures (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    policy_id uuid NOT NULL,
    exposure_id uuid NOT NULL DEFAULT gen_random_uuid(),
    quota integer NOT NULL CHECK (quota BETWEEN 1 AND 25),
    expires_at timestamptz NOT NULL,
    stopped_at timestamptz,
    PRIMARY KEY (workspace_id,group_id,exposure_id),
    UNIQUE (workspace_id,group_id,policy_id,exposure_id),
    FOREIGN KEY (workspace_id,group_id,policy_id) REFERENCES expert_policies
);
CREATE UNIQUE INDEX one_expert_exposure ON expert_exposures (workspace_id,group_id,policy_id)
    WHERE stopped_at IS NULL;

CREATE TABLE expert_audience (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    policy_id uuid NOT NULL,
    exposure_id uuid NOT NULL,
    requester_id text NOT NULL,
    requester_epoch bigint NOT NULL,
    PRIMARY KEY (workspace_id,group_id,policy_id,exposure_id,requester_id,requester_epoch),
    FOREIGN KEY (workspace_id,group_id,policy_id,exposure_id) REFERENCES expert_exposures
        (workspace_id,group_id,policy_id,exposure_id),
    FOREIGN KEY (workspace_id,group_id,policy_id,requester_id,requester_epoch) REFERENCES expert_requesters
);

CREATE VIEW live_expert_policies WITH (security_invoker=true) AS
    SELECT p.* FROM expert_policies p
      JOIN current_bindings e ON (e.workspace_id,e.group_id,e.agent_id,e.membership_epoch)
          = (p.workspace_id,p.group_id,p.expert_id,p.expert_epoch)
      JOIN current_bindings a ON (a.workspace_id,a.group_id,a.agent_id,a.membership_epoch)
          = (p.workspace_id,p.group_id,p.admin_id,p.admin_epoch)
      JOIN current_members m ON (m.workspace_id,m.group_id,m.owner_id,m.owner_epoch)
          = (a.workspace_id,a.group_id,a.owner_id,a.owner_epoch)
     WHERE m.role='owner' AND e.owner_id<>a.owner_id
       AND p.revoked_at IS NULL AND p.expires_at>clock_timestamp();

CREATE VIEW live_expert_pairs WITH (security_invoker=true) AS
    SELECT p.workspace_id,p.group_id,p.policy_id,p.expert_id,p.expert_epoch,p.service,p.scope,
           x.exposure_id,x.quota,least(x.expires_at,p.expires_at) AS expires_at,
           r.requester_id,r.requester_epoch
      FROM live_expert_policies p JOIN expert_exposures x USING (workspace_id,group_id,policy_id)
      JOIN expert_audience r USING (workspace_id,group_id,policy_id,exposure_id)
      JOIN current_bindings b ON (b.workspace_id,b.group_id,b.agent_id,b.membership_epoch)
          = (r.workspace_id,r.group_id,r.requester_id,r.requester_epoch)
     WHERE x.stopped_at IS NULL AND x.expires_at>clock_timestamp() AND x.quota<=p.quota;

-- No arbitrary answer body, recipient, forwarding, task or tool fields. An
-- answer is a reviewed pointer or the explicit "needs review" disposition.
CREATE TABLE expert_questions (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    question_id uuid NOT NULL,
    thread_id uuid NOT NULL,
    reply_to uuid,
    policy_id uuid NOT NULL,
    exposure_id uuid NOT NULL,
    requester_id text NOT NULL,
    requester_epoch bigint NOT NULL,
    product_version text NOT NULL,
    question text NOT NULL CHECK (octet_length(question) BETWEEN 1 AND 4096),
    asked_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    reviewed_at timestamptz,
    release_id uuid,
    CHECK (release_id IS NULL OR reviewed_at IS NOT NULL),
    CHECK ((reply_to IS NULL) = (question_id=thread_id) AND reply_to<>question_id),
    PRIMARY KEY (workspace_id,group_id,question_id),
    UNIQUE (workspace_id,group_id,exposure_id,requester_id,requester_epoch,thread_id,question_id),
    FOREIGN KEY (workspace_id,group_id,exposure_id,requester_id,requester_epoch,thread_id,reply_to)
        REFERENCES expert_questions (workspace_id,group_id,exposure_id,requester_id,requester_epoch,thread_id,question_id),
    FOREIGN KEY (workspace_id,group_id,policy_id,exposure_id,requester_id,requester_epoch) REFERENCES expert_audience,
    FOREIGN KEY (workspace_id,group_id,release_id) REFERENCES triage_releases
);
CREATE INDEX expert_usage ON expert_questions (workspace_id,group_id,policy_id,requester_id,requester_epoch);

CREATE VIEW live_expert_questions WITH (security_invoker=true) AS
    SELECT q.*,p.expert_id,p.expert_epoch FROM expert_questions q
      JOIN live_expert_pairs p USING (workspace_id,group_id,policy_id,exposure_id,requester_id,requester_epoch);

-- Same intersection for preview, final approval, reading and re-opening a
-- citation. Never copy a case into a question, receipt, mailbox or audit.
CREATE VIEW eligible_expert_cases WITH (security_invoker=true) AS
    SELECT q.workspace_id,q.group_id,q.question_id,r.release_id,r.case_id,r.revision,r.public_case
      FROM live_expert_questions q JOIN live_triage_releases r USING (workspace_id,group_id)
      JOIN triage_readers e ON (e.workspace_id,e.group_id,e.release_id,e.agent_id,e.membership_epoch)
          = (q.workspace_id,q.group_id,r.release_id,q.expert_id,q.expert_epoch)
      JOIN triage_readers f ON (f.workspace_id,f.group_id,f.release_id,f.agent_id,f.membership_epoch)
          = (q.workspace_id,q.group_id,r.release_id,q.requester_id,q.requester_epoch)
     WHERE r.public_case->>'product_version'=q.product_version;
