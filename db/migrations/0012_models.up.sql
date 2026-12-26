-- Empty on upgrade. A group ceiling does not authorize any session. Only the
-- disposable lab administrator can provision either row. No endpoint column,
-- credentials, real provider aliases or "default normal session" fallback.
CREATE TABLE model_routes (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    alias text NOT NULL DEFAULT 'openai-mock' CHECK (alias='openai-mock'),
    enabled boolean NOT NULL DEFAULT false,
    capture_max smallint NOT NULL DEFAULT 0 CHECK (capture_max BETWEEN 0 AND 2),
    retention_seconds integer NOT NULL DEFAULT 3600 CHECK (retention_seconds BETWEEN 1 AND 86400),
    requests_per_minute integer NOT NULL DEFAULT 60 CHECK (requests_per_minute BETWEEN 1 AND 1200),
    tokens_per_day integer NOT NULL DEFAULT 100000 CHECK (tokens_per_day BETWEEN 1 AND 10000000),
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (workspace_id,group_id),
    FOREIGN KEY (workspace_id,group_id) REFERENCES collaboration_groups
);

CREATE TABLE model_sessions (
    session_id uuid PRIMARY KEY REFERENCES sessions (session_id) ON DELETE CASCADE,
    mode text NOT NULL CHECK (mode IN ('normal','blind')),
    capture_max smallint NOT NULL DEFAULT 0 CHECK (capture_max BETWEEN 0 AND 2),
    expires_at timestamptz NOT NULL,
    -- Owner-writable narrowing only. A route grant binds this exact mock origin.
    version bigint NOT NULL DEFAULT 0 CHECK (version>=0),
    origin_hash bytea CHECK (octet_length(origin_hash)=32),
    allow_trace boolean NOT NULL DEFAULT false,
    allow_context boolean NOT NULL DEFAULT false,
    capture smallint NOT NULL DEFAULT 0 CHECK (capture BETWEEN 0 AND 2),
    CHECK (NOT allow_context OR allow_trace),
    CHECK (NOT allow_trace OR origin_hash IS NOT NULL),
    CHECK (capture=0 OR (capture=1 AND allow_trace) OR (capture=2 AND allow_context))
);

-- Knowing a version or having ordinary read access is not a model-use grant.
-- An approval pins one immutable publication and one binding.
CREATE TABLE model_publications (
    approval_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    source_id text NOT NULL,
    asset_id text NOT NULL,
    version text NOT NULL,
    binding_id uuid NOT NULL,
    run_id uuid NOT NULL,
    capture_max smallint NOT NULL DEFAULT 0 CHECK (capture_max BETWEEN 0 AND 2),
    expires_at timestamptz NOT NULL,
    FOREIGN KEY (workspace_id,group_id) REFERENCES model_routes,
    UNIQUE (workspace_id,group_id,source_id,asset_id,version,binding_id,run_id)
);

-- Shared across proxy instances. Unknown outcomes retain their full debit.
-- The single-use fence is H(session, H(key)); no prompt digest, account,
-- call timestamp or response. Not an audit or replayable operation receipt.
CREATE TABLE model_fences (
    fence bytea PRIMARY KEY CHECK (octet_length(fence)=32),
    expires_at timestamptz NOT NULL
);
CREATE INDEX model_fence_expiry ON model_fences (expires_at);
CREATE TABLE model_meter (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    day_no bigint NOT NULL,
    minute_no bigint NOT NULL,
    requests integer NOT NULL CHECK (requests>0),
    tokens bigint NOT NULL CHECK (tokens>=0),
    uncertain integer NOT NULL CHECK (uncertain>=0),
    PRIMARY KEY (workspace_id,group_id,day_no),
    FOREIGN KEY (workspace_id,group_id) REFERENCES model_routes
);

-- No arbitrary text or JSON column can hold a prompt, tool, credential or
-- output. The optional fragment is an enum index into three masked templates.
CREATE TABLE model_traces (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    owner_id text NOT NULL,
    session_id uuid NOT NULL REFERENCES model_sessions ON DELETE CASCADE,
    trace_id uuid NOT NULL,
    grant_version bigint NOT NULL,
    started_at timestamptz NOT NULL,
    elapsed_ms bigint NOT NULL CHECK (elapsed_ms>=0),
    expires_at timestamptz NOT NULL,
    status text NOT NULL CHECK (status IN ('completed','cancelled','interrupted','failed','limited','timeout')),
    prompt_tokens integer,
    completion_tokens integer,
    label smallint CHECK (label BETWEEN 1 AND 3),
    approval_id uuid REFERENCES model_publications ON DELETE CASCADE,
    PRIMARY KEY (session_id,trace_id),
    FOREIGN KEY (workspace_id,group_id,agent_id,membership_epoch) REFERENCES group_agents,
    FOREIGN KEY (workspace_id,agent_id,owner_id) REFERENCES agents (workspace_id,agent_id,owner_id),
    CHECK ((prompt_tokens IS NULL)=(completion_tokens IS NULL)),
    CHECK (prompt_tokens BETWEEN 0 AND 16777216 AND completion_tokens BETWEEN 0 AND 16777216),
    CHECK (approval_id IS NULL OR label IS NOT NULL)
);
CREATE INDEX model_trace_list ON model_traces (session_id,started_at DESC,trace_id DESC);
CREATE INDEX model_trace_expiry ON model_traces (expires_at);

CREATE VIEW model_trace_metadata WITH (security_invoker=true) AS
    SELECT workspace_id,group_id,agent_id,membership_epoch,owner_id,session_id,
           trace_id,started_at,grant_version,label,approval_id,
           jsonb_build_object(
               'trace_id',trace_id,'model','openai-mock','status',status,
               'started_at',floor(extract(epoch FROM started_at))::bigint,
               'expires_at',floor(extract(epoch FROM expires_at))::bigint,
               'elapsed_ms',elapsed_ms,
               'capture',CASE WHEN label IS NULL THEN 'trace' ELSE 'trace_context' END,
               'usage',CASE WHEN prompt_tokens IS NOT NULL THEN jsonb_build_object(
                   'prompt_tokens',prompt_tokens,'completion_tokens',completion_tokens,
                   'total_tokens',prompt_tokens+completion_tokens) END
           ) AS metadata
      FROM model_traces WHERE expires_at>clock_timestamp();
