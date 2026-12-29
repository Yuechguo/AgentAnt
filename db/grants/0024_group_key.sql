-- Ordinary mail locks this invoker view in every deployment. Without the
-- intranet installer marker there is no RLS allow policy for the guest rows.
GRANT SELECT, UPDATE (active) ON current_communication_bindings TO ant_proxy;
GRANT EXECUTE ON FUNCTION quick_enabled() TO ant_proxy;
GRANT SELECT (workspace_id,group_id,agent_id,membership_epoch,fingerprint,expires_at,revoked_at)
    ON quick_participants TO ant_proxy;

DO $$ BEGIN
    IF to_regclass('public.agentant_deployment') IS NULL THEN RETURN; END IF;
    IF NOT EXISTS (SELECT FROM agentant_deployment WHERE mode='intranet') THEN RETURN; END IF;

    GRANT SELECT, INSERT, UPDATE (version,mode,name,summary,contacts,ttl_seconds,capacity,paused,generation)
        ON quick_policies TO ant_proxy;
    CREATE POLICY quick_policy ON quick_policies TO ant_proxy USING (quick_enabled());

    -- Replacement is DELETE + INSERT under the group lock; no verifier read.
    GRANT SELECT (workspace_id,group_id), INSERT, DELETE ON quick_group_keys TO ant_proxy;
    CREATE POLICY quick_key ON quick_group_keys TO ant_proxy USING (quick_enabled());

    GRANT SELECT (generation,name,description,joined_at), UPDATE (revoked_at)
        ON quick_participants TO ant_proxy;
    CREATE POLICY quick_read ON quick_participants FOR SELECT TO ant_proxy USING (quick_enabled());
    CREATE POLICY quick_revoke ON quick_participants FOR UPDATE TO ant_proxy
        USING (quick_enabled() AND revoked_at IS NULL) WITH CHECK (revoked_at IS NOT NULL);
    GRANT SELECT ON quick_roster TO ant_proxy;
    GRANT EXECUTE ON FUNCTION quick_status(quick_policies,integer),quick_full(quick_policies,integer),
        enroll_quick_participant(text,bytea,bytea,text,text,integer) TO ant_proxy;

    GRANT SELECT, INSERT (bucket), UPDATE (started_at,attempts) ON quick_admission TO ant_proxy;
    CREATE POLICY quick_limit ON quick_admission TO ant_proxy USING (quick_enabled());
END $$;
