-- Nonces are shared by all proxies. Commit them independently of the business
-- transaction so even a rejected operation cannot be replayed on another node.
CREATE TABLE signed_request_nonces (
    fingerprint bytea NOT NULL CHECK (octet_length(fingerprint)=32),
    nonce uuid NOT NULL,
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (fingerprint,nonce)
);
CREATE INDEX signed_request_expiry ON signed_request_nonces (expires_at);
ALTER TABLE signed_request_nonces ENABLE ROW LEVEL SECURITY;

-- Keep the 0019 entry point intact during upgrades. Both kinds of device and
-- workload traffic pay into the SAME buckets and compete for the same leases.
-- The two selectors are mutually exclusive; a signer is never a session token.
CREATE FUNCTION admit_request(credential_digest bytea, signer bytea, traffic text, ticket uuid)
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
    IF (credential_digest IS NULL) = (signer IS NULL) THEN RETURN 'unbound'; END IF;
    IF signer IS NOT NULL THEN
        SELECT workspace_id,group_id,agent_id,membership_epoch INTO actor
          FROM public.quick_participants p JOIN public.current_communication_bindings b
               USING (workspace_id,group_id,agent_id,membership_epoch)
         WHERE p.fingerprint=signer;
    ELSE
        SELECT workspace_id,group_id,agent_id,membership_epoch INTO actor
          FROM public.current_sessions JOIN public.current_bindings
               USING (workspace_id,group_id,agent_id,membership_epoch)
         WHERE token_hash=credential_digest;
        IF NOT FOUND THEN
            SELECT workspace_id,group_id,agent_id,membership_epoch INTO actor
              FROM public.runtime_grants g JOIN public.current_bindings
                   USING (workspace_id,group_id,agent_id,membership_epoch)
             WHERE g.token_hash=credential_digest AND g.revoked_at IS NULL AND g.expires_at>clock_timestamp();
        END IF;
    END IF;
    IF NOT FOUND THEN RETURN 'unbound'; END IF;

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
    SELECT count(*), count(*) FILTER (WHERE (agent_id,membership_epoch) =
                          (actor.agent_id,actor.membership_epoch))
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
REVOKE ALL ON FUNCTION admit_request(bytea,bytea,text,uuid) FROM PUBLIC;
