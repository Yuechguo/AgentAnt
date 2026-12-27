-- The single-use lab migrator has no marker. Do not let an environment
-- variable alone enable account creation on that or a federated database.
DO $$ BEGIN
    IF to_regclass('public.agentant_deployment') IS NULL THEN
        RETURN;
    END IF;
    GRANT SELECT (mode) ON agentant_deployment TO ant_proxy;
    IF NOT EXISTS (SELECT FROM agentant_deployment WHERE mode='intranet') THEN
        RETURN;
    END IF;

    GRANT EXECUTE ON FUNCTION allow_device_listener(bytea,uuid,text,text,text,integer) TO ant_proxy;
    REVOKE SELECT ON login_proofs FROM ant_proxy;
    GRANT INSERT (workspace_id,owner_id) ON people TO ant_proxy;
    CREATE POLICY intranet_signup ON people FOR INSERT TO ant_proxy
        WITH CHECK (active AND owner_id ~ '^[a-z][a-z0-9_-]{2,47}$');
    CREATE POLICY intranet_scope ON people AS RESTRICTIVE TO ant_proxy
        USING (workspace_id='intranet' AND current_setting('agentant.intranet',true)='on'
               AND current_setting('agentant.issuer',true) IS NULL);
    CREATE POLICY intranet_logins ON owner_logins AS RESTRICTIVE TO ant_proxy
        USING (workspace_id='intranet' AND current_setting('agentant.intranet',true)='on'
               AND federation_id IS NULL);
    CREATE POLICY intranet_sessions ON sessions AS RESTRICTIVE TO ant_proxy
        USING (workspace_id='intranet' AND current_setting('agentant.intranet',true)='on'
               AND login_id IS NOT NULL);

    GRANT SELECT, INSERT (owner_id,password_phc) ON intranet_passwords TO ant_proxy;
    CREATE POLICY intranet_password ON intranet_passwords TO ant_proxy
        USING (current_setting('agentant.intranet',true)='on');
    GRANT SELECT, INSERT (bucket), UPDATE (started_at,attempts) ON intranet_admission TO ant_proxy;
    CREATE POLICY intranet_limits ON intranet_admission TO ant_proxy
        USING (current_setting('agentant.intranet',true)='on');

    GRANT SELECT, INSERT (start_key_hash,user_hash,device_hash,device_id,group_id,agent_id),
        UPDATE (owner_id,reviewed_by,preview_hash,state,join_request_id,binding_epoch,granted_until,session_id),
        DELETE ON intranet_devices TO ant_proxy;
    CREATE POLICY intranet_devices_read ON intranet_devices FOR SELECT TO ant_proxy
        USING (current_setting('agentant.intranet',true)='on');
    CREATE POLICY intranet_devices_start ON intranet_devices FOR INSERT TO ant_proxy
        WITH CHECK (current_setting('agentant.intranet',true)='on' AND state='pending');
    CREATE POLICY intranet_devices_advance ON intranet_devices FOR UPDATE TO ant_proxy
        USING (current_setting('agentant.intranet',true)='on' AND state NOT IN ('denied','issued'))
        WITH CHECK (current_setting('agentant.intranet',true)='on');
    CREATE POLICY intranet_devices_expire ON intranet_devices FOR DELETE TO ant_proxy
        USING (current_setting('agentant.intranet',true)='on' AND expires_at<=clock_timestamp()
               AND (granted_until IS NULL OR granted_until<=clock_timestamp()));
END $$;
