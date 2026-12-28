-- current_logins was created in 0002. PostgreSQL expanded its SELECT l.*
-- at creation time, so the federation_id added to owner_logins in 0020
-- is not a column of that view. Keep its liveness and revocation checks
-- and check provenance on the same underlying login, not on the view.
-- Replace in place: 0022 grants EXECUTE only on intranet installations.
CREATE OR REPLACE FUNCTION allow_device_listener(
    browser_hash bytea, device_session uuid, sender text, question text, answer text, budget integer
) RETURNS uuid LANGUAGE plpgsql SECURITY DEFINER
    SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE
    scope record;
    issued uuid;
BEGIN
    IF current_setting('agentant.intranet',true) IS DISTINCT FROM 'on'
       OR current_setting('agentant.issuer',true) IS NOT NULL THEN
        RETURN NULL;
    END IF;
    SELECT d.workspace_id,d.group_id,d.agent_id,d.owner_id,d.binding_epoch,
           g.policy_rev,s.expires_at,b.membership_epoch AS sender_epoch INTO scope
      FROM intranet_devices d
      JOIN current_logins l USING (workspace_id,owner_id)
      JOIN collaboration_groups g USING (workspace_id,group_id)
      JOIN owner_logins o ON (o.workspace_id,o.login_id)=(l.workspace_id,l.login_id)
      JOIN current_sessions s ON (s.workspace_id,s.group_id,s.agent_id,s.membership_epoch,s.session_id)
           =(d.workspace_id,d.group_id,d.agent_id,d.binding_epoch,d.session_id)
      JOIN current_bindings a ON (a.workspace_id,a.group_id,a.agent_id,a.owner_id,a.membership_epoch)
           =(d.workspace_id,d.group_id,d.agent_id,d.owner_id,d.binding_epoch)
      JOIN current_bindings b ON (b.workspace_id,b.group_id,b.agent_id)=(d.workspace_id,d.group_id,sender)
     WHERE d.session_id=device_session AND d.state='issued' AND l.token_hash=browser_hash
       AND o.federation_id IS NULL AND l.login_id<>s.login_id AND d.agent_id<>sender
       AND NOT EXISTS (SELECT FROM support_groups x WHERE (x.workspace_id,x.group_id)=(d.workspace_id,d.group_id))
       FOR SHARE OF l,g,s,a,b;
    IF NOT FOUND THEN RETURN NULL; END IF;

    INSERT INTO mail_automation AS prev
       (workspace_id,group_id,agent_id,membership_epoch,owner_id,policy_rev,sender_id,sender_epoch,
        runtime_sessions,tools_restricted,replay_safe,max_rounds,hourly_calls,hourly_units,
        units_per_call,expires_at,listener_request,listener_answer)
    VALUES (scope.workspace_id,scope.group_id,scope.agent_id,scope.binding_epoch,scope.owner_id,
            scope.policy_rev,sender,scope.sender_epoch,ARRAY[device_session],true,true,1,budget,budget,
            1,scope.expires_at,question,answer)
    ON CONFLICT (workspace_id,group_id,agent_id,membership_epoch) DO UPDATE
       SET approval_id=excluded.approval_id,policy_rev=excluded.policy_rev,
           sender_id=excluded.sender_id,sender_epoch=excluded.sender_epoch,
           runtime_sessions=excluded.runtime_sessions,expires_at=excluded.expires_at,stopped_at=NULL,
           hourly_calls=excluded.hourly_calls,hourly_units=excluded.hourly_units,
           listener_request=excluded.listener_request,listener_answer=excluded.listener_answer
     WHERE prev.listener_request IS NOT NULL AND
        (prev.stopped_at IS NOT NULL OR prev.expires_at<=clock_timestamp()
         OR prev.policy_rev<>excluded.policy_rev
         OR NOT EXISTS (SELECT FROM current_sessions s WHERE s.session_id=ANY(prev.runtime_sessions)))
    RETURNING approval_id INTO issued;
    RETURN issued;
END $$;
REVOKE ALL ON FUNCTION allow_device_listener(bytea,uuid,text,text,text,integer) FROM PUBLIC;
