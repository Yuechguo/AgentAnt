-- No row means managed. The access-policy version is independent of both
-- the key generation and the live (including expiry) communication roster.
CREATE TABLE quick_policies (
    workspace_id text NOT NULL DEFAULT 'intranet' CHECK (workspace_id='intranet'),
    group_id text NOT NULL CHECK (lower(group_id)<>'fde-support'),
    version bigint NOT NULL CHECK (version>0),
    mode text NOT NULL CHECK (mode IN ('managed','public','private')),
    name text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 64),
    summary text NOT NULL CHECK (char_length(summary)<=240),
    contacts jsonb NOT NULL CHECK (jsonb_typeof(contacts)='array' AND jsonb_array_length(contacts)<=4),
    ttl_seconds integer NOT NULL CHECK (ttl_seconds BETWEEN 3600 AND 604800),
    capacity integer NOT NULL CHECK (capacity BETWEEN 1 AND 100),
    paused boolean NOT NULL,
    generation bigint NOT NULL CHECK (generation>=0 AND (mode='managed' OR generation>0)),
    PRIMARY KEY (workspace_id,group_id),
    FOREIGN KEY (workspace_id,group_id) REFERENCES collaboration_groups
);

-- Only the enrollment function reads the verifier. Rotation replaces it;
-- neither a directory query nor a replay receipt needs access to it.
CREATE TABLE quick_group_keys (
    workspace_id text NOT NULL DEFAULT 'intranet' CHECK (workspace_id='intranet'),
    group_id text NOT NULL,
    generation bigint NOT NULL CHECK (generation>0),
    key_hash bytea NOT NULL CHECK (octet_length(key_hash)=32),
    PRIMARY KEY (workspace_id,group_id),
    FOREIGN KEY (workspace_id,group_id) REFERENCES quick_policies
);

CREATE TABLE quick_participants (
    workspace_id text NOT NULL DEFAULT 'intranet' CHECK (workspace_id='intranet'),
    group_id text NOT NULL,
    agent_id text NOT NULL CHECK (agent_id ~ '^ga_[0-9a-f]{32}$'),
    membership_epoch bigint NOT NULL,
    public_key bytea NOT NULL CHECK (octet_length(public_key)=32),
    fingerprint bytea GENERATED ALWAYS AS (sha256(public_key)) STORED UNIQUE,
    generation bigint NOT NULL CHECK (generation>0),
    name text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 48),
    description text NOT NULL CHECK (char_length(description) BETWEEN 1 AND 200),
    joined_at timestamptz NOT NULL,
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    PRIMARY KEY (workspace_id,group_id,agent_id,membership_epoch),
    UNIQUE (workspace_id,agent_id),
    FOREIGN KEY (workspace_id,group_id) REFERENCES quick_policies,
    FOREIGN KEY (workspace_id,group_id,agent_id,membership_epoch) REFERENCES group_agents
);
CREATE INDEX quick_expiry ON quick_participants (workspace_id,group_id,expires_at) WHERE revoked_at IS NULL;

-- Directory, site enrollments and bounded group buckets, including attempts
-- against unknown names. Never charge the Owner/device enrollment lane.
CREATE TABLE quick_admission (
    bucket integer PRIMARY KEY CHECK (bucket BETWEEN -2 AND 65535),
    started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    attempts integer NOT NULL DEFAULT 1 CHECK (attempts BETWEEN 1 AND 600)
);
ALTER TABLE quick_policies ENABLE ROW LEVEL SECURITY;
ALTER TABLE quick_group_keys ENABLE ROW LEVEL SECURITY;
ALTER TABLE quick_participants ENABLE ROW LEVEL SECURITY;
ALTER TABLE quick_admission ENABLE ROW LEVEL SECURITY;

CREATE FUNCTION quick_enabled() RETURNS boolean LANGUAGE sql STABLE SECURITY INVOKER
SET search_path=pg_catalog,pg_temp AS $$
    SELECT coalesce(current_setting('agentant.group_key_join',true)='on'
                AND current_setting('agentant.intranet',true)='on'
                AND current_setting('agentant.issuer',true) IS NULL, false)
$$;
REVOKE ALL ON FUNCTION quick_enabled() FROM PUBLIC;

-- Keep a single lockable base relation for FOR SHARE OF b. The first branch
-- is exactly current_bindings. The second substitutes an inactive, non-login
-- person but still checks both original membership and binding fences.
CREATE VIEW current_communication_bindings WITH (security_invoker=true) AS
    SELECT a.* FROM group_agents a WHERE a.active
      AND NOT EXISTS (SELECT FROM revocation_log r WHERE r.workspace_id=a.workspace_id
                       AND r.kind='binding' AND r.subject_id=a.view_id)
      AND (EXISTS (SELECT FROM current_members m WHERE
                 (m.workspace_id,m.group_id,m.owner_id,m.owner_epoch)=
                 (a.workspace_id,a.group_id,a.owner_id,a.owner_epoch))
        OR (quick_enabled() AND a.workspace_id='intranet' AND a.owner_id LIKE 'guest:%'
            AND NOT EXISTS (SELECT FROM support_groups s WHERE
                            (s.workspace_id,s.group_id)=(a.workspace_id,a.group_id))
            AND EXISTS (
                SELECT FROM quick_participants q
                  JOIN group_members m USING (workspace_id,group_id)
                  JOIN people p USING (workspace_id,owner_id)
                 WHERE (q.workspace_id,q.group_id,q.agent_id,q.membership_epoch)=
                       (a.workspace_id,a.group_id,a.agent_id,a.membership_epoch)
                   AND (m.owner_id,m.owner_epoch)=(a.owner_id,a.owner_epoch)
                   AND m.active AND m.role='member' AND NOT p.active
                   AND q.revoked_at IS NULL AND q.expires_at>clock_timestamp()
                   AND NOT EXISTS (SELECT FROM revocation_log r WHERE r.workspace_id=m.workspace_id
                                   AND r.kind='member' AND r.subject_id=m.member_id))));

CREATE VIEW quick_roster WITH (security_invoker=true) AS
    SELECT b.workspace_id,b.group_id,b.agent_id,b.membership_epoch,q.agent_id IS NOT NULL AS temporary,
           CASE WHEN q.agent_id IS NULL THEN jsonb_build_object('kind','registered','agent_id',b.agent_id)
                ELSE jsonb_build_object('kind','temporary','agent_id',b.agent_id,'name',q.name,
                        'description',q.description,'expires_at',floor(extract(epoch FROM q.expires_at))::bigint)
           END AS member
      FROM current_communication_bindings b LEFT JOIN quick_participants q
           USING (workspace_id,group_id,agent_id,membership_epoch)
     WHERE b.workspace_id='intranet';

-- The next member can send to all current members (the sender is excluded).
CREATE FUNCTION quick_full(p quick_policies, recipient_limit integer)
RETURNS boolean LANGUAGE sql STABLE SECURITY INVOKER SET search_path=pg_catalog,pg_temp AS $$
    SELECT count(*)>recipient_limit OR count(*) FILTER (WHERE temporary)>=(p).capacity
      FROM public.quick_roster r WHERE (r.workspace_id,r.group_id)=((p).workspace_id,(p).group_id)
$$;

-- A contact must be reachable by a new visitor, not just by an existing
-- member. Never turn a temporary address into a published contact.
CREATE FUNCTION quick_status(p quick_policies, recipient_limit integer)
RETURNS TABLE(state text,contacts jsonb) LANGUAGE sql STABLE SECURITY INVOKER
SET search_path=pg_catalog,pg_temp AS $$
    SELECT CASE WHEN (p).mode='managed' OR (p).paused OR ((p).mode='private' AND live='[]')
                     THEN 'paused'
                WHEN public.quick_full(p,recipient_limit) THEN 'full' ELSE 'open' END, live
      FROM (SELECT coalesce(jsonb_agg(c ORDER BY pos),'[]') AS live
              FROM jsonb_array_elements((p).contacts) WITH ORDINALITY AS x(c,pos)
             WHERE c->>'kind'='person' OR (c->>'kind'='agent' AND EXISTS (
                SELECT FROM public.quick_policies t JOIN public.current_bindings b USING (workspace_id,group_id)
                 WHERE t.workspace_id=(p).workspace_id AND t.group_id<>(p).group_id
                   AND t.group_id=c->>'group_id' AND b.agent_id=c->>'agent_id'
                   AND t.mode='public' AND NOT t.paused AND NOT public.quick_full(t,recipient_limit)
                   AND NOT EXISTS (SELECT FROM public.support_groups s WHERE
                                   (s.workspace_id,s.group_id)=(t.workspace_id,t.group_id))))) valid
$$;
REVOKE ALL ON FUNCTION quick_full(quick_policies,integer),quick_status(quick_policies,integer) FROM PUBLIC;

-- The proxy cannot INSERT an inactive person or a quick binding directly.
-- No caller-chosen principal, address, epoch, role, workspace or deadline.
-- The proxy holds the same group lock before its idempotency lookup.
CREATE FUNCTION enroll_quick_participant(team text, proof bytea, signing_key bytea,
                                         label text, bio text, recipient_limit integer)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
DECLARE
    policy public.quick_policies%ROWTYPE;
    guest text := 'guest:' || gen_random_uuid()::text;
    address text := 'ga_' || replace(gen_random_uuid()::text,'-','');
    stamp timestamptz;
BEGIN
    IF NOT public.quick_enabled() OR recipient_limit IS NULL OR recipient_limit NOT BETWEEN 1 AND 1024
       OR to_regclass('public.agentant_deployment') IS NULL THEN RETURN 'unlisted'; END IF;
    IF NOT EXISTS (SELECT FROM public.agentant_deployment WHERE mode='intranet') THEN RETURN 'unlisted'; END IF;
    PERFORM FROM public.collaboration_groups WHERE workspace_id='intranet' AND group_id=team FOR UPDATE;
    SELECT p.* INTO policy FROM public.quick_policies p
     WHERE p.workspace_id='intranet' AND p.group_id=team AND p.mode<>'managed'
       AND NOT EXISTS (SELECT FROM public.support_groups s WHERE
                       (s.workspace_id,s.group_id)=(p.workspace_id,p.group_id));
    IF NOT FOUND THEN RETURN 'unlisted'; END IF;
    IF proof IS NULL OR (policy.mode='public' AND
        proof<>sha256(convert_to('pub:' || team || ':' || policy.generation,'UTF8')))
       OR (policy.mode='private' AND NOT EXISTS (
           SELECT FROM public.quick_group_keys k WHERE k.workspace_id='intranet' AND k.group_id=team
              AND k.generation=policy.generation AND k.key_hash=proof)) THEN RETURN 'forbidden'; END IF;
    IF (SELECT state FROM public.quick_status(policy,recipient_limit)) IS DISTINCT FROM 'open' THEN
        RETURN 'closed';
    END IF;
    INSERT INTO public.people (workspace_id,owner_id,active) VALUES ('intranet',guest,false);
    INSERT INTO public.agents (workspace_id,agent_id,owner_id) VALUES ('intranet',address,guest);
    INSERT INTO public.group_members (workspace_id,group_id,owner_id,owner_epoch,role)
        VALUES ('intranet',team,guest,1,'member');
    INSERT INTO public.group_agents (workspace_id,group_id,agent_id,owner_id,owner_epoch,membership_epoch)
        VALUES ('intranet',team,address,guest,1,1);
    stamp := date_trunc('second',clock_timestamp());
    INSERT INTO public.quick_participants
        (group_id,agent_id,membership_epoch,public_key,generation,name,description,joined_at,expires_at)
        VALUES (team,address,1,signing_key,policy.generation,label,bio,stamp,
                stamp+policy.ttl_seconds*interval '1 second');
    RETURN 'joined';
END $$;
REVOKE ALL ON FUNCTION enroll_quick_participant(text,bytea,bytea,text,text,integer) FROM PUBLIC;
