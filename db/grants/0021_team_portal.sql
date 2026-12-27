-- No permissions on the local, lab or enterprise installations. An
-- intranet deployment also requires the opt-in connection setting.
DO $$ BEGIN
    IF to_regclass('public.agentant_deployment') IS NULL THEN
        RETURN;
    END IF;
    IF NOT EXISTS (SELECT FROM agentant_deployment WHERE mode='intranet') THEN
        RETURN;
    END IF;

    GRANT SELECT, INSERT (workspace_id,group_id,owner_id,agent_id),
          UPDATE (state,membership_epoch) ON team_join_requests TO ant_proxy;
    CREATE POLICY team_read ON team_join_requests FOR SELECT TO ant_proxy
        USING (workspace_id='intranet' AND current_setting('agentant.intranet',true)='on');
    CREATE POLICY team_apply ON team_join_requests FOR INSERT TO ant_proxy
        WITH CHECK (workspace_id='intranet' AND current_setting('agentant.intranet',true)='on'
                    AND state='pending');
    CREATE POLICY team_decide ON team_join_requests FOR UPDATE TO ant_proxy
        USING (workspace_id='intranet' AND current_setting('agentant.intranet',true)='on'
               AND state='pending')
        WITH CHECK (state IN ('joined','denied'));

    GRANT SELECT, INSERT (workspace_id,owner_id,agent_id,group_id,expires_at)
        ON group_creation_grants TO ant_proxy;
    CREATE POLICY grant_read ON group_creation_grants FOR SELECT TO ant_proxy
        USING (workspace_id='intranet' AND current_setting('agentant.intranet',true)='on');
    CREATE POLICY grant_issue ON group_creation_grants FOR INSERT TO ant_proxy
        WITH CHECK (workspace_id='intranet' AND current_setting('agentant.intranet',true)='on'
            AND expires_at BETWEEN statement_timestamp()+interval '60 seconds'
                               AND statement_timestamp()+interval '86400 seconds');

    GRANT SELECT (grant_id), INSERT (grant_id,outcome,request_id) ON group_grant_closures TO ant_proxy;
    CREATE POLICY closure_read ON group_grant_closures FOR SELECT TO ant_proxy
        USING (current_setting('agentant.intranet',true)='on');
    CREATE POLICY closure_write ON group_grant_closures FOR INSERT TO ant_proxy
        WITH CHECK (current_setting('agentant.intranet',true)='on');
END $$;
