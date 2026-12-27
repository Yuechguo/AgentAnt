-- Only the database administrator can change ceilings. The invoker function
-- charges existing bindings, without any privilege over identity or mail.
GRANT EXECUTE ON FUNCTION admit_request(bytea, text, uuid) TO ant_proxy;
GRANT SELECT ON request_limits, request_agent_limits TO ant_proxy;
GRANT SELECT, INSERT, UPDATE (tokens, refilled_at)
    ON request_group_buckets, request_agent_buckets TO ant_proxy;
GRANT SELECT, INSERT, DELETE ON request_slots TO ant_proxy;

-- Per LOGIN role, across processes (including old + new during a rollout).
-- SQLx pools: 8 each. The synthetic job executor uses one direct connection.
ALTER ROLE ant_proxy CONNECTION LIMIT 32;
ALTER ROLE ant_ingest CONNECTION LIMIT 16;
ALTER ROLE ant_worker CONNECTION LIMIT 16;
ALTER ROLE ant_jobs CONNECTION LIMIT 8;

DO $$
DECLARE
    available integer := current_setting('max_connections')::integer
        - current_setting('superuser_reserved_connections')::integer
        - current_setting('reserved_connections')::integer;
    recovery_reserve integer := 8;
BEGIN
    IF (SELECT sum(rolconnlimit) FROM pg_roles
         WHERE rolname IN ('ant_proxy', 'ant_ingest', 'ant_worker', 'ant_jobs'))
       + recovery_reserve >= available THEN
        RAISE EXCEPTION 'Insufficient connection headroom for AgentAnt and recovery';
    END IF;
END;
$$;
