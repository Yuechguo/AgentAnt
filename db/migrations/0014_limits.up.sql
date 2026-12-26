-- Policy is operator-owned. A NULL pair is the fallback for newly created
-- groups. Overrides replace a complete row, never the in-flight counters.
CREATE TABLE request_limits (
    lane text NOT NULL CHECK (lane IN ('mail', 'knowledge', 'control')),
    workspace_id text,
    group_id text,
    group_rpm integer NOT NULL CHECK (group_rpm BETWEEN 1 AND 6000000),
    group_burst integer NOT NULL CHECK (group_burst BETWEEN 1 AND 100000),
    group_active integer NOT NULL CHECK (group_active BETWEEN 0 AND 512),
    agent_rpm integer NOT NULL CHECK (agent_rpm BETWEEN 1 AND 6000000),
    agent_burst integer NOT NULL CHECK (agent_burst BETWEEN 1 AND 100000),
    agent_active integer NOT NULL CHECK (agent_active BETWEEN 0 AND 512),
    UNIQUE NULLS NOT DISTINCT (lane, workspace_id, group_id),
    FOREIGN KEY (workspace_id, group_id) REFERENCES collaboration_groups MATCH FULL
);

INSERT INTO request_limits
    (lane, group_rpm, group_burst, group_active, agent_rpm, agent_burst, agent_active)
VALUES
    ('mail',      120000, 4000, 12, 60000, 2000, 8),
    ('knowledge',   6000,  200,  4,  3000,  100, 2),
    ('control',    30000, 1000,  8, 15000,  500, 4);

CREATE TABLE request_agent_limits (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    lane text NOT NULL CHECK (lane IN ('mail', 'knowledge', 'control')),
    rpm integer NOT NULL CHECK (rpm BETWEEN 1 AND 6000000),
    burst integer NOT NULL CHECK (burst BETWEEN 1 AND 100000),
    max_active integer NOT NULL CHECK (max_active BETWEEN 0 AND 512),
    PRIMARY KEY (workspace_id, group_id, agent_id, membership_epoch, lane),
    FOREIGN KEY (workspace_id, group_id, agent_id, membership_epoch) REFERENCES group_agents
);

-- No FK/row locks on the live authorization path. Only the current session
-- lookup below creates buckets. Storage is per scope, not per request/window.
CREATE TABLE request_group_buckets (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    lane text NOT NULL,
    tokens double precision NOT NULL CHECK (tokens >= 0),
    refilled_at timestamptz NOT NULL,
    PRIMARY KEY (workspace_id, group_id, lane)
);

CREATE TABLE request_agent_buckets (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    lane text NOT NULL,
    tokens double precision NOT NULL CHECK (tokens >= 0),
    refilled_at timestamptz NOT NULL,
    PRIMARY KEY (workspace_id, group_id, agent_id, membership_epoch, lane)
);

-- A short lease, never a PostgreSQL connection held through the handler.
CREATE TABLE request_slots (
    request_id uuid PRIMARY KEY,
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    lane text NOT NULL,
    expires_at timestamptz NOT NULL
);
CREATE INDEX request_slots_scope ON request_slots (workspace_id, group_id, lane, expires_at);

-- One SQLx round trip and one autocommit. VOLATILE/READ COMMITTED is important:
-- after the per-group lock, read fresh agent credits and committed leases.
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
    SELECT workspace_id, group_id, agent_id, membership_epoch INTO actor
      FROM public.current_sessions s JOIN public.current_bindings b
           USING (workspace_id, group_id, agent_id, membership_epoch)
     WHERE s.token_hash = credential_digest;
    IF NOT FOUND THEN
        -- Could be an Owner login, a proof, or an invalid/revoked credential.
        -- The original handler always owns authorization.
        RETURN 'unbound';
    END IF;

    SELECT * INTO STRICT policy FROM public.request_limits
     WHERE lane = traffic AND (workspace_id IS NULL OR
            (workspace_id, group_id) = (actor.workspace_id, actor.group_id))
     ORDER BY workspace_id NULLS LAST LIMIT 1;
    SELECT * INTO custom FROM public.request_agent_limits
     WHERE (workspace_id, group_id, agent_id, membership_epoch, lane) =
           (actor.workspace_id, actor.group_id, actor.agent_id, actor.membership_epoch, traffic);
    IF FOUND THEN
        policy.agent_rpm := custom.rpm;
        policy.agent_burst := custom.burst;
        policy.agent_active := custom.max_active;
    END IF;

    INSERT INTO public.request_group_buckets
        VALUES (actor.workspace_id, actor.group_id, traffic, policy.group_burst, clock_timestamp())
        ON CONFLICT DO NOTHING;
    SELECT * INTO STRICT team FROM public.request_group_buckets
     WHERE (workspace_id, group_id, lane) = (actor.workspace_id, actor.group_id, traffic)
       FOR UPDATE;

    stamp := clock_timestamp();
    team.tokens := least(policy.group_burst, team.tokens +
        greatest(0, extract(epoch FROM stamp - team.refilled_at)) * policy.group_rpm / 60);
    IF team.tokens < 1 THEN RETURN 'group_rate'; END IF;

    SELECT * INTO member FROM public.request_agent_buckets
     WHERE (workspace_id, group_id, agent_id, membership_epoch, lane) =
           (actor.workspace_id, actor.group_id, actor.agent_id, actor.membership_epoch, traffic);
    IF FOUND THEN
        member.tokens := least(policy.agent_burst, member.tokens +
            greatest(0, extract(epoch FROM stamp - member.refilled_at)) * policy.agent_rpm / 60);
    ELSE
        member.tokens := policy.agent_burst;
    END IF;
    IF member.tokens < 1 THEN RETURN 'agent_rate'; END IF;

    -- Expiry outlasts bound_request (8 s). A lost response, cancellation or
    -- crashed proxy can temporarily reduce capacity but cannot pin it forever.
    DELETE FROM public.request_slots
     WHERE (workspace_id, group_id, lane) = (actor.workspace_id, actor.group_id, traffic)
       AND expires_at <= stamp;
    SELECT count(*), count(*) FILTER (WHERE (agent_id, membership_epoch) =
                           (actor.agent_id, actor.membership_epoch))
      INTO group_used, agent_used FROM public.request_slots
     WHERE (workspace_id, group_id, lane) = (actor.workspace_id, actor.group_id, traffic);
    IF group_used >= policy.group_active THEN RETURN 'group_active'; END IF;
    IF agent_used >= policy.agent_active THEN RETURN 'agent_active'; END IF;

    -- Debit only after both checks. In particular, a noisy rejected agent
    -- cannot drain another agent's credits by retrying.
    UPDATE public.request_group_buckets
       SET tokens = team.tokens - 1, refilled_at = greatest(stamp, team.refilled_at)
     WHERE (workspace_id, group_id, lane) = (actor.workspace_id, actor.group_id, traffic);
    IF NOT FOUND THEN RAISE EXCEPTION 'Missing group charge'; END IF;
    INSERT INTO public.request_agent_buckets
        VALUES (actor.workspace_id, actor.group_id, actor.agent_id, actor.membership_epoch,
                traffic, member.tokens - 1, greatest(stamp, member.refilled_at))
        ON CONFLICT (workspace_id, group_id, agent_id, membership_epoch, lane)
        DO UPDATE SET tokens = EXCLUDED.tokens, refilled_at = EXCLUDED.refilled_at;
    IF NOT FOUND THEN RAISE EXCEPTION 'Missing agent charge'; END IF;
    INSERT INTO public.request_slots
        VALUES (ticket, actor.workspace_id, actor.group_id, actor.agent_id,
                actor.membership_epoch, traffic, stamp + interval '10 seconds');
    IF NOT FOUND THEN RAISE EXCEPTION 'Missing request lease'; END IF;
    RETURN 'admitted';
END;
$$;
REVOKE EXECUTE ON FUNCTION admit_request(bytea, text, uuid) FROM PUBLIC;
