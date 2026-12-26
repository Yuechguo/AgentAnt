-- Private rows never participate in discovery. NULL body is a tombstone,
-- retaining ownership and version for retry without retaining private text.
CREATE TABLE library_memories (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    owner_id text NOT NULL,
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    version bigint NOT NULL DEFAULT 1 CHECK (version > 0),
    body text CHECK (octet_length(body) BETWEEN 1 AND 32768),
    PRIMARY KEY (workspace_id,group_id,id),
    FOREIGN KEY (workspace_id,group_id,agent_id,membership_epoch) REFERENCES group_agents,
    FOREIGN KEY (workspace_id,agent_id,owner_id) REFERENCES agents (workspace_id,agent_id,owner_id)
);
CREATE INDEX library_personal ON library_memories (workspace_id,group_id,agent_id,membership_epoch,id)
    WHERE body IS NOT NULL;

-- The head serializes new revisions, never points a running task at "latest".
CREATE TABLE library_assets (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    asset_id uuid NOT NULL DEFAULT gen_random_uuid(),
    author_id text NOT NULL,
    author_epoch bigint NOT NULL,
    kind text NOT NULL CHECK (kind IN ('summary','method','counterexample','skill')),
    latest bigint NOT NULL DEFAULT 1 CHECK (latest > 0),
    PRIMARY KEY (workspace_id,group_id,asset_id),
    FOREIGN KEY (workspace_id,group_id,author_id,author_epoch) REFERENCES group_agents
);

CREATE TABLE library_versions (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    asset_id uuid NOT NULL,
    version bigint NOT NULL CHECK (version > 0),
    run_id uuid NOT NULL,
    policy_rev bigint NOT NULL,
    reviewer_id text NOT NULL,
    reviewer_epoch bigint NOT NULL,
    memory_id uuid,
    memory_version bigint CHECK (memory_version > 0),
    document jsonb,
    digest text NOT NULL CHECK (digest ~ '^[0-9a-f]{64}$'),
    review_digest text NOT NULL CHECK (review_digest ~ '^[0-9a-f]{64}$'),
    state text NOT NULL DEFAULT 'draft'
        CHECK (state IN ('draft','submitted','approved','rejected','withdrawn')),
    reviewed_at timestamptz,
    recommended boolean NOT NULL DEFAULT false,
    expires_at timestamptz NOT NULL DEFAULT clock_timestamp() + interval '30 days',
    PRIMARY KEY (workspace_id,group_id,asset_id,version),
    UNIQUE (workspace_id,group_id,run_id),
    FOREIGN KEY (workspace_id,group_id,asset_id) REFERENCES library_assets,
    FOREIGN KEY (workspace_id,group_id,reviewer_id,reviewer_epoch) REFERENCES group_agents,
    FOREIGN KEY (workspace_id,group_id,memory_id) REFERENCES library_memories,
    CHECK ((memory_id IS NULL) = (memory_version IS NULL)),
    CHECK ((state='withdrawn') = (document IS NULL)),
    CHECK (digest=encode(sha256(convert_to(document->>'body','UTF8')),'hex')),
    CHECK (review_digest=encode(sha256(convert_to(run_id::text || ':' || document::text,'UTF8')),'hex')),
    CHECK (NOT recommended OR state='approved'),
    CHECK (state NOT IN ('approved','rejected') OR reviewed_at IS NOT NULL)
);
CREATE INDEX library_derivatives ON library_versions (workspace_id,group_id,memory_id)
    WHERE memory_id IS NOT NULL;

CREATE TABLE library_readers (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    run_id uuid NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    PRIMARY KEY (workspace_id,group_id,run_id,agent_id),
    FOREIGN KEY (workspace_id,group_id,run_id) REFERENCES library_versions (workspace_id,group_id,run_id),
    FOREIGN KEY (workspace_id,group_id,agent_id,membership_epoch) REFERENCES group_agents
);

-- Evidence can only be an imported pin: there is no recursive path through
-- the shared search view that could bypass an upstream revocation.
CREATE TABLE library_evidence (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    run_id uuid NOT NULL,
    source_id text NOT NULL CHECK (source_id <> 'library'),
    asset_id text NOT NULL,
    version text NOT NULL,
    binding_id uuid NOT NULL,
    source_run_id uuid NOT NULL,
    digest text NOT NULL,
    PRIMARY KEY (workspace_id,group_id,run_id,source_id,asset_id,version),
    FOREIGN KEY (workspace_id,group_id,run_id) REFERENCES library_versions (workspace_id,group_id,run_id)
);

CREATE TABLE library_bindings (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    run_id uuid NOT NULL,
    digest text NOT NULL,
    PRIMARY KEY (workspace_id,group_id,agent_id,membership_epoch,run_id),
    FOREIGN KEY (workspace_id,group_id,agent_id,membership_epoch) REFERENCES group_agents,
    FOREIGN KEY (workspace_id,group_id,run_id) REFERENCES library_versions (workspace_id,group_id,run_id)
);

CREATE TABLE library_task_locks (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    task_id text NOT NULL,
    mail_grant_id uuid NOT NULL,
    asset_id uuid NOT NULL,
    run_id uuid NOT NULL,
    PRIMARY KEY (workspace_id,group_id,agent_id,membership_epoch,task_id,asset_id),
    FOREIGN KEY (workspace_id,group_id,task_id,agent_id,membership_epoch)
        REFERENCES task_agents ON DELETE CASCADE,
    FOREIGN KEY (workspace_id,group_id,agent_id,membership_epoch,run_id)
        REFERENCES library_bindings ON DELETE CASCADE
);

-- This view is internal, including for author/reviewer reads. A lost reader
-- or one reader's lost source pin invalidates the *entire* derived version.
CREATE VIEW library_live WITH (security_invoker=true) AS
    SELECT v.*,a.author_id,a.author_epoch,a.kind
      FROM library_versions v
      JOIN library_assets a USING (workspace_id,group_id,asset_id)
      JOIN collaboration_groups g USING (workspace_id,group_id,policy_rev)
      JOIN current_bindings author
        ON (author.workspace_id,author.group_id,author.agent_id,author.membership_epoch)
         = (v.workspace_id,v.group_id,a.author_id,a.author_epoch)
      JOIN current_bindings reviewer
        ON (reviewer.workspace_id,reviewer.group_id,reviewer.agent_id,reviewer.membership_epoch)
         = (v.workspace_id,v.group_id,v.reviewer_id,v.reviewer_epoch)
     WHERE v.state <> 'withdrawn' AND v.expires_at > clock_timestamp()
       AND author.owner_id <> reviewer.owner_id
       AND (v.memory_id IS NULL OR EXISTS (
           SELECT FROM library_memories m
            WHERE (m.workspace_id,m.group_id,m.id,m.version,m.owner_id,m.agent_id,m.membership_epoch)
                = (v.workspace_id,v.group_id,v.memory_id,v.memory_version,
                   author.owner_id,a.author_id,a.author_epoch) AND m.body IS NOT NULL
       ))
       AND (SELECT count(*) FROM library_readers r
             WHERE (r.workspace_id,r.group_id,r.run_id)=(v.workspace_id,v.group_id,v.run_id))
           = jsonb_array_length(v.document->'audience')
       AND (SELECT count(*) FROM library_evidence e
             WHERE (e.workspace_id,e.group_id,e.run_id)=(v.workspace_id,v.group_id,v.run_id))
           = jsonb_array_length(v.document->'dependencies')
       AND NOT EXISTS (
           SELECT FROM library_readers r
            WHERE (r.workspace_id,r.group_id,r.run_id)=(v.workspace_id,v.group_id,v.run_id)
              AND (NOT (v.document->'audience' ? r.agent_id) OR NOT EXISTS (
                   SELECT FROM current_bindings c
                    WHERE (c.workspace_id,c.group_id,c.agent_id,c.membership_epoch)
                        = (r.workspace_id,r.group_id,r.agent_id,r.membership_epoch)
              ) OR EXISTS (
                   SELECT FROM library_evidence e
                    WHERE (e.workspace_id,e.group_id,e.run_id)=(v.workspace_id,v.group_id,v.run_id)
                      AND NOT EXISTS (
                          SELECT FROM readable_assets p JOIN source_bindings b USING (binding_id)
                           WHERE (p.workspace_id,p.group_id,p.agent_id,p.membership_epoch)
                               = (r.workspace_id,r.group_id,r.agent_id,r.membership_epoch)
                             AND b.task_id IS NULL
                             AND (p.source_id,p.asset_id,p.version,p.binding_id,p.run_id,p.digest)
                               = (e.source_id,e.asset_id,e.version,e.binding_id,e.source_run_id,e.digest)
                      )
              ))
       );

CREATE VIEW library_published WITH (security_invoker=true) AS
    SELECT v.*,r.agent_id,r.membership_epoch FROM library_live v
      JOIN library_readers r USING (workspace_id,group_id,run_id)
     WHERE v.state='approved';

-- Exactly the columns of readable_assets. Never export the private lineage,
-- the review packet, the audience or the attachment bodies to shared search.
CREATE VIEW readable_library WITH (security_invoker=true,security_barrier=true) AS
    SELECT workspace_id,group_id,agent_id,membership_epoch,'library'::text AS source_id,
           asset_id::text AS asset_id,version::text AS version,kind,digest,
           document->>'body' AS body,'library:' || asset_id::text || ':' || version::text AS locator,
           asset_id AS binding_id,run_id
      FROM library_published;

CREATE VIEW library_bindable WITH (security_invoker=true) AS
    SELECT p.*,jsonb_build_object(
        'source_id','library','asset_id',asset_id,'version',version::text,'digest',digest,
        'name',document->>'name','trigger',document->>'trigger') AS descriptor
      FROM library_published p
     WHERE kind='skill' AND document @> '{"allow_bind":true}';

CREATE VIEW library_locked WITH (security_invoker=true) AS
    SELECT s.*,l.task_id FROM library_bindable s
      JOIN library_bindings b USING (workspace_id,group_id,agent_id,membership_epoch,run_id,digest)
      JOIN library_task_locks l USING (workspace_id,group_id,agent_id,membership_epoch,run_id,asset_id)
      JOIN task_agents t USING (workspace_id,group_id,agent_id,membership_epoch,task_id,mail_grant_id);
