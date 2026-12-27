-- Credentials for a single delegated service. They are deliberately NOT
-- sessions and cannot be used for mail, login, registry changes or approval.
CREATE TABLE runtime_grants (
    grant_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id text NOT NULL, group_id text NOT NULL,
    agent_id text NOT NULL, membership_epoch bigint NOT NULL,
    service_id uuid NOT NULL,
    token_hash bytea NOT NULL UNIQUE CHECK (octet_length(token_hash)=32),
    max_calls integer NOT NULL CHECK (max_calls BETWEEN 1 AND 1000),
    used integer NOT NULL DEFAULT 0 CHECK (used BETWEEN 0 AND max_calls),
    expires_at timestamptz NOT NULL, revoked_at timestamptz,
    FOREIGN KEY (workspace_id,group_id,service_id) REFERENCES registry_services,
    FOREIGN KEY (workspace_id,group_id,agent_id,membership_epoch) REFERENCES group_agents
);
CREATE INDEX runtime_grant_owner ON runtime_grants
    (workspace_id,group_id,agent_id,membership_epoch,expires_at DESC);

-- Only a reviewed, finite template may outlive its creator's session. A
-- schedule never stores a bearer or a user-supplied command, URL or webhook.
CREATE TABLE workflow_triggers (
    trigger_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id text NOT NULL, group_id text NOT NULL,
    agent_id text NOT NULL, membership_epoch bigint NOT NULL,
    policy_rev bigint NOT NULL, spec jsonb NOT NULL,
    event_name text, next_due timestamptz, interval_seconds integer,
    remaining integer NOT NULL CHECK (remaining BETWEEN 0 AND 100),
    expires_at timestamptz NOT NULL,
    status text NOT NULL DEFAULT 'active' CHECK (status IN ('active','blocked','completed','revoked')),
    last_error text, created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((event_name IS NULL) <> (next_due IS NULL)),
    CHECK (interval_seconds IS NULL OR interval_seconds BETWEEN 60 AND 2592000),
    FOREIGN KEY (workspace_id,group_id,agent_id,membership_epoch) REFERENCES group_agents
);
CREATE INDEX workflow_clock ON workflow_triggers (next_due)
    WHERE status='active' AND next_due IS NOT NULL;
CREATE INDEX workflow_trigger_owner ON workflow_triggers
    (workspace_id,group_id,agent_id,membership_epoch,created_at DESC);

CREATE TABLE workflow_runs (
    run_id uuid PRIMARY KEY,
    workspace_id text NOT NULL, group_id text NOT NULL,
    agent_id text NOT NULL, membership_epoch bigint NOT NULL,
    name text NOT NULL,
    status text NOT NULL DEFAULT 'running'
        CHECK (status IN ('running','paused','ready','awaiting_approval','published','cancelled','failed')),
    revision bigint NOT NULL DEFAULT 0 CHECK (revision>=0),
    total integer NOT NULL CHECK (total BETWEEN 1 AND 64),
    required integer NOT NULL CHECK (required BETWEEN 1 AND total),
    allow_partial boolean NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    deadline timestamptz NOT NULL,
    trigger_id uuid REFERENCES workflow_triggers, event_id text,
    UNIQUE (trigger_id,event_id),
    UNIQUE (workspace_id,group_id,run_id),
    CHECK ((trigger_id IS NULL)=(event_id IS NULL)),
    FOREIGN KEY (workspace_id,group_id,agent_id,membership_epoch) REFERENCES group_agents
);
CREATE INDEX workflow_owner ON workflow_runs
    (workspace_id,group_id,agent_id,membership_epoch,created_at DESC,run_id DESC);
CREATE INDEX workflow_deadlines ON workflow_runs (deadline) WHERE status IN ('running','paused');

-- Data and evidence live in the existing two-party, revocable mailbox.
-- Each step points at its original request and latest terminal response.
CREATE TABLE workflow_steps (
    request_id uuid PRIMARY KEY, step_id text NOT NULL,
    workspace_id text NOT NULL, group_id text NOT NULL, run_id uuid NOT NULL,
    agent_id text NOT NULL, membership_epoch bigint NOT NULL,
    service_id uuid NOT NULL, capability text NOT NULL, version text NOT NULL,
    replay_safe boolean NOT NULL,
    message_id uuid NOT NULL, response_id uuid,
    status text NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending','accepted','progress','result','declined','timeout',
                          'cancelled','uncertain','failed')),
    progress integer NOT NULL DEFAULT 0 CHECK (progress BETWEEN 0 AND 100),
    lease_epoch bigint NOT NULL DEFAULT 0 CHECK (lease_epoch>=0),
    holder uuid, lease_until timestamptz, manual boolean NOT NULL DEFAULT false,
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts>=0),
    usage jsonb, updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((holder IS NULL)=(lease_until IS NULL)),
    CHECK ((holder IS NOT NULL)=(status IN ('accepted','progress'))),
    CHECK ((response_id IS NOT NULL)=(status IN ('result','declined'))),
    UNIQUE (run_id,step_id),
    FOREIGN KEY (workspace_id,group_id,run_id) REFERENCES workflow_runs(workspace_id,group_id,run_id),
    FOREIGN KEY (workspace_id,group_id,service_id) REFERENCES registry_services,
    FOREIGN KEY (workspace_id,group_id,agent_id,membership_epoch) REFERENCES group_agents,
    FOREIGN KEY (workspace_id,group_id,message_id) REFERENCES messages,
    FOREIGN KEY (workspace_id,group_id,response_id) REFERENCES messages
);
CREATE INDEX workflow_pending ON workflow_steps
    (workspace_id,group_id,agent_id,membership_epoch,service_id,request_id)
    WHERE status IN ('pending','uncertain');
CREATE INDEX workflow_leases ON workflow_steps (lease_until) WHERE lease_until IS NOT NULL;

-- The per-run revision is both an optimistic write fence and a durable,
-- gap-free event cursor. Events do not copy a question, result or context.
CREATE TABLE workflow_events (
    run_id uuid NOT NULL REFERENCES workflow_runs, revision bigint NOT NULL,
    step_id text, kind text NOT NULL,
    occurred_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (run_id,revision),
    FOREIGN KEY (run_id,step_id) REFERENCES workflow_steps(run_id,step_id)
);
CREATE TABLE workflow_drafts (
    run_id uuid NOT NULL, revision bigint NOT NULL, body text NOT NULL,
    recipients jsonb NOT NULL, asset_refs jsonb NOT NULL,
    digest text NOT NULL CHECK (digest ~ '^[a-f0-9]{64}$'),
    PRIMARY KEY (run_id,revision),
    FOREIGN KEY (run_id,revision) REFERENCES workflow_events,
    CHECK (octet_length(body) BETWEEN 1 AND 32768),
    CHECK (jsonb_array_length(recipients) BETWEEN 1 AND 64)
);

-- A service credential is *not* a session, but must consume the same shared
-- rate and concurrency budgets, including when the last user session is gone.
-- Preserve 0014 (and its grants) for rollback; there is one live admission
-- path for both kinds of traffic. Authorization remains in the handler.
ALTER FUNCTION admit_request(bytea,text,uuid) RENAME TO admit_session_v1;
CREATE FUNCTION admit_request(credential_digest bytea, traffic text, ticket uuid)
RETURNS text LANGUAGE plpgsql VOLATILE SECURITY INVOKER
SET search_path = pg_catalog, pg_temp
SET lock_timeout = '150ms'
AS $$
DECLARE
    actor record;
    policy public.request_limits%ROWTYPE;
    custom public.request_agent_limits%ROWTYPE;
    team public.request_group_buckets%ROWTYPE;
    member public.request_agent_buckets%ROWTYPE;
    stamp timestamptz;
    group_used integer;
    agent_used integer;
BEGIN
    SELECT workspace_id,group_id,agent_id,membership_epoch INTO actor
      FROM public.current_sessions JOIN public.current_bindings
           USING (workspace_id,group_id,agent_id,membership_epoch)
     WHERE token_hash=credential_digest;
    IF NOT FOUND THEN
        SELECT workspace_id,group_id,agent_id,membership_epoch INTO actor
          FROM public.runtime_grants g JOIN public.current_bindings
               USING (workspace_id,group_id,agent_id,membership_epoch)
         WHERE g.token_hash=credential_digest AND g.revoked_at IS NULL AND g.expires_at>clock_timestamp();
        IF NOT FOUND THEN RETURN 'unbound'; END IF;
    END IF;

    SELECT * INTO STRICT policy FROM public.request_limits
     WHERE lane=traffic AND (workspace_id IS NULL OR
           (workspace_id,group_id)=(actor.workspace_id,actor.group_id))
     ORDER BY workspace_id NULLS LAST LIMIT 1;
    SELECT * INTO custom FROM public.request_agent_limits
     WHERE (workspace_id,group_id,agent_id,membership_epoch,lane)=
           (actor.workspace_id,actor.group_id,actor.agent_id,actor.membership_epoch,traffic);
    IF FOUND THEN
        policy.agent_rpm := custom.rpm;
        policy.agent_burst := custom.burst;
        policy.agent_active := custom.max_active;
    END IF;

    -- As in 0014, serialize on the group bucket, check both limits before
    -- debiting either one, and expire abandoned request leases.
    INSERT INTO public.request_group_buckets
        VALUES (actor.workspace_id,actor.group_id,traffic,policy.group_burst,clock_timestamp())
        ON CONFLICT DO NOTHING;
    SELECT * INTO STRICT team FROM public.request_group_buckets
     WHERE (workspace_id,group_id,lane)=(actor.workspace_id,actor.group_id,traffic) FOR UPDATE;
    stamp := clock_timestamp();
    team.tokens := least(policy.group_burst,team.tokens +
        greatest(0,extract(epoch FROM stamp-team.refilled_at))*policy.group_rpm/60);
    IF team.tokens < 1 THEN RETURN 'group_rate'; END IF;
    SELECT * INTO member FROM public.request_agent_buckets
     WHERE (workspace_id,group_id,agent_id,membership_epoch,lane)=
           (actor.workspace_id,actor.group_id,actor.agent_id,actor.membership_epoch,traffic);
    IF FOUND THEN
        member.tokens := least(policy.agent_burst,member.tokens +
            greatest(0,extract(epoch FROM stamp-member.refilled_at))*policy.agent_rpm/60);
    ELSE
        member.tokens := policy.agent_burst;
    END IF;
    IF member.tokens < 1 THEN RETURN 'agent_rate'; END IF;
    DELETE FROM public.request_slots
     WHERE (workspace_id,group_id,lane)=(actor.workspace_id,actor.group_id,traffic)
       AND expires_at<=stamp;
    SELECT count(*),count(*) FILTER (WHERE (agent_id,membership_epoch)=(actor.agent_id,actor.membership_epoch))
      INTO group_used,agent_used FROM public.request_slots
     WHERE (workspace_id,group_id,lane)=(actor.workspace_id,actor.group_id,traffic);
    IF group_used>=policy.group_active THEN RETURN 'group_active'; END IF;
    IF agent_used>=policy.agent_active THEN RETURN 'agent_active'; END IF;
    UPDATE public.request_group_buckets
       SET tokens=team.tokens-1,refilled_at=greatest(stamp,team.refilled_at)
     WHERE (workspace_id,group_id,lane)=(actor.workspace_id,actor.group_id,traffic);
    IF NOT FOUND THEN RAISE EXCEPTION 'Missing group charge'; END IF;
    INSERT INTO public.request_agent_buckets
        VALUES (actor.workspace_id,actor.group_id,actor.agent_id,actor.membership_epoch,
                traffic,member.tokens-1,greatest(stamp,member.refilled_at))
        ON CONFLICT (workspace_id,group_id,agent_id,membership_epoch,lane)
        DO UPDATE SET tokens=EXCLUDED.tokens,refilled_at=EXCLUDED.refilled_at;
    IF NOT FOUND THEN RAISE EXCEPTION 'Missing agent charge'; END IF;
    INSERT INTO public.request_slots
        VALUES (ticket,actor.workspace_id,actor.group_id,actor.agent_id,
                actor.membership_epoch,traffic,stamp+interval '10 seconds');
    IF NOT FOUND THEN RAISE EXCEPTION 'Missing request lease'; END IF;
    RETURN 'admitted';
END;
$$;
REVOKE EXECUTE ON FUNCTION admit_request(bytea,text,uuid) FROM PUBLIC;
