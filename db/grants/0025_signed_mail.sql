GRANT EXECUTE ON FUNCTION admit_request(bytea,bytea,text,uuid) TO ant_proxy;
DO $$ BEGIN
    IF to_regclass('public.agentant_deployment') IS NULL THEN RETURN; END IF;
    IF NOT EXISTS (SELECT FROM agentant_deployment WHERE mode='intranet') THEN RETURN; END IF;

    GRANT SELECT, INSERT, DELETE ON signed_request_nonces TO ant_proxy;
    CREATE POLICY signed_requests ON signed_request_nonces AS RESTRICTIVE TO ant_proxy
        USING (current_setting('agentant.intranet',true)='on' AND
               current_setting('agentant.group_key_join',true)='on');
    CREATE POLICY signed_nonce_read ON signed_request_nonces FOR SELECT TO ant_proxy USING (true);
    CREATE POLICY signed_nonce_add ON signed_request_nonces FOR INSERT TO ant_proxy
        WITH CHECK (expires_at <= clock_timestamp() + interval '65 seconds');
    CREATE POLICY signed_nonce_cleanup ON signed_request_nonces FOR DELETE TO ant_proxy
        USING (expires_at <= clock_timestamp());
END $$;
