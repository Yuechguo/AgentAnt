-- A card belongs to one incarnation of its author AND of the author's
-- discussion permission. A status-only task participant has neither access
-- nor a way to recover an old card by getting a fresh discussion grant.
CREATE TABLE contexts (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    context_id text NOT NULL,
    task_id text NOT NULL,
    author_agent_id text NOT NULL,
    author_epoch bigint NOT NULL,
    author_grant_id uuid NOT NULL,
    head_version bigint NOT NULL DEFAULT 1 CHECK (head_version > 0),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    PRIMARY KEY (workspace_id,group_id,context_id),
    FOREIGN KEY (workspace_id,group_id,author_agent_id,author_epoch) REFERENCES group_agents
);
CREATE INDEX contexts_by_task ON contexts (workspace_id,group_id,task_id,context_id);

-- Append only. The internal pins include the publication run; the wire
-- references in body do not. They must be checked even for text-only reads.
CREATE TABLE context_versions (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    context_id text NOT NULL,
    version bigint NOT NULL CHECK (version > 0),
    parent_version bigint GENERATED ALWAYS AS (nullif(version-1,0)) STORED,
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    body jsonb NOT NULL CHECK (jsonb_typeof(body)='object' AND body ? 'refs'),
    pins jsonb NOT NULL CHECK (jsonb_array_length(pins)=jsonb_array_length(body->'refs')),
    changed_fields text[] NOT NULL,
    PRIMARY KEY (workspace_id,group_id,context_id,version),
    FOREIGN KEY (workspace_id,group_id,context_id) REFERENCES contexts,
    FOREIGN KEY (workspace_id,group_id,context_id,parent_version) REFERENCES context_versions
);

-- Requests are addressed to a task participant. An optional, reader-supplied
-- context ID is only a constraint on acceptance, never a discovery oracle.
CREATE TABLE context_requests (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    request_id uuid NOT NULL,
    task_id text NOT NULL,
    context_id text,
    author_agent_id text NOT NULL,
    author_epoch bigint NOT NULL,
    author_grant_id uuid NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    mail_grant_id uuid NOT NULL,
    mode text NOT NULL CHECK (mode IN ('snapshot','follow')),
    fields text[] NOT NULL,
    expires_at timestamptz NOT NULL,
    closed_at timestamptz,
    PRIMARY KEY (workspace_id,group_id,request_id),
    FOREIGN KEY (workspace_id,group_id,author_agent_id,author_epoch) REFERENCES group_agents,
    FOREIGN KEY (workspace_id,group_id,agent_id,membership_epoch) REFERENCES group_agents,
    CHECK (agent_id <> author_agent_id),
    CHECK (mode <> 'follow' OR (context_id IS NOT NULL AND cardinality(fields)>0))
);
CREATE INDEX context_pending ON context_requests (workspace_id,group_id,task_id,request_id)
    WHERE closed_at IS NULL;

CREATE TABLE context_grants (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    grant_id uuid NOT NULL DEFAULT gen_random_uuid(),
    request_id uuid,
    context_id text NOT NULL,
    version bigint NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    mail_grant_id uuid NOT NULL,
    mode text NOT NULL CHECK (mode IN ('snapshot','follow')),
    fields text[] NOT NULL,
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    PRIMARY KEY (workspace_id,group_id,grant_id),
    UNIQUE (workspace_id,group_id,request_id),
    FOREIGN KEY (workspace_id,group_id,request_id) REFERENCES context_requests,
    FOREIGN KEY (workspace_id,group_id,context_id,version) REFERENCES context_versions,
    FOREIGN KEY (workspace_id,group_id,agent_id,membership_epoch) REFERENCES group_agents,
    CHECK (mode <> 'follow' OR (request_id IS NOT NULL AND cardinality(fields)>0))
);
CREATE INDEX context_readers ON context_grants (workspace_id,group_id,context_id,agent_id)
    WHERE revoked_at IS NULL;
-- Reissuing a withdrawn snapshot could silently bring back dependencies of
-- old messages. Share a new revision instead.
CREATE UNIQUE INDEX one_context_snapshot ON context_grants
    (workspace_id,group_id,context_id,version,agent_id,membership_epoch) WHERE mode='snapshot';

CREATE VIEW context_participants WITH (security_invoker=true) AS
    SELECT t.workspace_id,t.group_id,t.task_id,t.agent_id,t.membership_epoch,t.mail_grant_id
      FROM task_agents t JOIN current_bindings USING (workspace_id,group_id,agent_id,membership_epoch)
     WHERE t.mail_grant_id IS NOT NULL;

-- Author, directed snapshots and opt-in follows all pass the same member,
-- task and expiration fences. This view alone is NOT a body permission.
CREATE VIEW context_scopes WITH (security_invoker=true) AS
    SELECT c.workspace_id,c.group_id,c.context_id,c.task_id,c.head_version,
           c.author_agent_id,c.author_epoch,s.*
      FROM contexts c JOIN context_participants a
        ON (a.workspace_id,a.group_id,a.task_id,a.agent_id,a.membership_epoch,a.mail_grant_id)
         = (c.workspace_id,c.group_id,c.task_id,c.author_agent_id,c.author_epoch,c.author_grant_id)
     CROSS JOIN LATERAL (
        SELECT a.agent_id,a.membership_epoch,NULL::uuid AS grant_id,NULL::uuid AS request_id,
               'snapshot'::text AS mode,1::bigint AS start_version,'{}'::text[] AS fields,c.expires_at
        UNION ALL
        SELECT g.agent_id,g.membership_epoch,g.grant_id,g.request_id,g.mode,g.version,g.fields,
               least(g.expires_at,c.expires_at)
          FROM context_grants g JOIN context_participants r
            USING (workspace_id,group_id,agent_id,membership_epoch,mail_grant_id)
         WHERE (g.workspace_id,g.group_id,g.context_id)=(c.workspace_id,c.group_id,c.context_id)
           AND r.task_id=c.task_id AND g.revoked_at IS NULL AND g.expires_at>clock_timestamp()
     ) s
     WHERE c.revoked_at IS NULL AND c.expires_at>clock_timestamp();

-- No post-filtering in callers: even an incremental read only receives
-- projected JSON. A fact's embedded asset ID belongs to the refs field.
CREATE VIEW context_projections WITH (security_invoker=true) AS
    SELECT s.*,v.version,
           jsonb_build_object(
               'context_id',s.context_id,'version',v.version,'parent_version',v.parent_version,
               'group_id',s.group_id,'task_id',s.task_id,'author_agent_id',s.author_agent_id,
               'mode',s.mode,'grant_id',s.grant_id,'partial',cardinality(s.fields)>0,
               'updated_at',v.updated_at,'expires_at',s.expires_at,'allow_forward',false)
           || CASE WHEN cardinality(s.fields)=0 THEN jsonb_build_object('changed_fields',v.changed_fields)
                   ELSE '{}'::jsonb END AS meta,
           CASE WHEN cardinality(s.fields)=0 THEN v.body ELSE (
               SELECT jsonb_object_agg(k,CASE WHEN k='facts' AND NOT ('refs'=ANY(s.fields))
                   THEN coalesce((SELECT jsonb_agg(fact-'ref') FROM jsonb_array_elements(val) f(fact)),'[]')
                   ELSE val END)
                 FROM jsonb_each(v.body) e(k,val) WHERE k=ANY(s.fields)
           ) END AS body
      FROM context_scopes s JOIN context_versions v USING (workspace_id,group_id,context_id)
     WHERE (s.grant_id IS NULL OR v.version=s.start_version
            OR (s.mode='follow' AND v.version>s.start_version))
       AND NOT EXISTS (
           SELECT FROM jsonb_to_recordset(v.pins)
               AS p(source_id text,asset_id text,version text,binding_id uuid,run_id uuid,digest text)
           CROSS JOIN (VALUES (s.author_agent_id,s.author_epoch),(s.agent_id,s.membership_epoch)) u(id,epoch)
           WHERE NOT EXISTS (
               SELECT FROM readable_assets x JOIN source_bindings b USING (binding_id)
                WHERE (x.workspace_id,x.group_id,x.agent_id,x.membership_epoch)
                    = (s.workspace_id,s.group_id,u.id,u.epoch)
                  AND (b.task_id IS NULL OR b.task_id=s.task_id)
                  AND (x.source_id,x.asset_id,x.version,x.binding_id,x.run_id,x.digest)
                    = (p.source_id,p.asset_id,p.version,p.binding_id,p.run_id,p.digest)
           )
       );

-- Stable contract for mail, bootstrap and other consumers of COMPLETE cards.
-- Even a subscription naming all currently known fields is not a snapshot.
CREATE VIEW readable_contexts WITH (security_invoker=true) AS
    SELECT workspace_id,group_id,agent_id,membership_epoch,context_id,version,task_id,meta||body AS card
      FROM context_projections WHERE mode='snapshot' AND cardinality(fields)=0;
