-- The self-service realm is a separate, initially empty deployment. None of
-- these tables (or the ability to insert people) is granted in other modes.
CREATE TABLE intranet_passwords (
    workspace_id text NOT NULL DEFAULT 'intranet' CHECK (workspace_id='intranet'),
    owner_id text PRIMARY KEY CHECK (owner_id ~ '^[a-z][a-z0-9_-]{2,47}$'),
    password_phc text NOT NULL CHECK (password_phc LIKE '$argon2id$v=19$%' AND octet_length(password_phc)<=256),
    FOREIGN KEY (workspace_id,owner_id) REFERENCES people
);

-- A fixed number of buckets bounds storage even for unknown account names.
-- This per-account admission is shared by all proxy instances, independent
-- of the TLS gateway's IP limits. Bucket -1 caps anonymous device starts.
CREATE TABLE intranet_admission (
    bucket integer PRIMARY KEY CHECK (bucket BETWEEN -1 AND 65535),
    started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    attempts integer NOT NULL DEFAULT 1 CHECK (attempts BETWEEN 1 AND 120)
);

-- The short confirmation code and the long polling secret are independent.
-- Only digests are stored. A preview is locked to the reviewing login, and
-- redemption is locked to the exact binding epoch approved by the group.
CREATE TABLE intranet_devices (
    authorization_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id text NOT NULL DEFAULT 'intranet' CHECK (workspace_id='intranet'),
    start_key_hash bytea NOT NULL UNIQUE CHECK (octet_length(start_key_hash)=32),
    user_hash bytea NOT NULL UNIQUE CHECK (octet_length(user_hash)=32),
    device_hash bytea NOT NULL UNIQUE CHECK (octet_length(device_hash)=32),
    device_id text NOT NULL,
    group_id text NOT NULL,
    agent_id text NOT NULL,
    expires_at timestamptz NOT NULL DEFAULT clock_timestamp() + interval '15 minutes',
    state text NOT NULL DEFAULT 'pending'
        CHECK (state IN ('pending','denied','waiting_for_group','approved','issued')),
    owner_id text,
    reviewed_by uuid,
    preview_hash bytea CHECK (octet_length(preview_hash)=32),
    join_request_id uuid REFERENCES team_join_requests(request_id),
    binding_epoch bigint CHECK (binding_epoch>0),
    granted_until timestamptz,
    session_id uuid UNIQUE REFERENCES sessions(session_id),
    FOREIGN KEY (workspace_id,owner_id) REFERENCES people,
    FOREIGN KEY (workspace_id,reviewed_by) REFERENCES owner_logins,
    FOREIGN KEY (workspace_id,group_id,agent_id,binding_epoch) REFERENCES group_agents,
    CHECK ((owner_id IS NULL) = (reviewed_by IS NULL)),
    CHECK ((owner_id IS NULL) = (preview_hash IS NULL)),
    CHECK (state='pending' OR owner_id IS NOT NULL),
    CHECK ((state IN ('approved','waiting_for_group','issued')) = (granted_until IS NOT NULL)),
    CHECK (state<>'waiting_for_group' OR join_request_id IS NOT NULL),
    CHECK (state NOT IN ('approved','issued') OR binding_epoch IS NOT NULL),
    CHECK ((state='issued') = (session_id IS NOT NULL))
);
CREATE INDEX intranet_device_expiry ON intranet_devices (expires_at);
CREATE INDEX intranet_device_owner ON intranet_devices (owner_id) WHERE session_id IS NOT NULL;

ALTER TABLE intranet_devices ENABLE ROW LEVEL SECURITY;
ALTER TABLE intranet_passwords ENABLE ROW LEVEL SECURITY;
ALTER TABLE intranet_admission ENABLE ROW LEVEL SECURITY;

-- E08 still defaults to notify-only. A self-service rule is much narrower
-- than an externally provisioned handler: one device, one live sender, one
-- literal question/answer, no evidence, no tools, no recursive replies.
ALTER TABLE mail_automation
    ADD COLUMN listener_request text,
    ADD COLUMN listener_answer text,
    ADD CONSTRAINT literal_listener CHECK (
        (listener_request IS NULL AND listener_answer IS NULL) OR
        (listener_request IS NOT NULL AND listener_answer IS NOT NULL
         AND workspace_id='intranet' AND cardinality(runtime_sessions)=1
         AND octet_length(listener_request) BETWEEN 1 AND 1024
         AND octet_length(listener_answer) BETWEEN 1 AND 1024
         AND tools_restricted AND replay_safe AND max_rounds=1
         AND units_per_call=1 AND hourly_units=hourly_calls AND evidence_run IS NULL));

-- Keep the proxy's general mail_automation privileges at read + STOP. The
-- only enable operation requires a live browser login and its own enrolled
-- device. Neither the caller nor the CLI supplies the epochs or deadline.
CREATE FUNCTION allow_device_listener(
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
      JOIN current_sessions s ON (s.workspace_id,s.group_id,s.agent_id,s.membership_epoch,s.session_id)
           =(d.workspace_id,d.group_id,d.agent_id,d.binding_epoch,d.session_id)
      JOIN current_bindings a ON (a.workspace_id,a.group_id,a.agent_id,a.owner_id,a.membership_epoch)
           =(d.workspace_id,d.group_id,d.agent_id,d.owner_id,d.binding_epoch)
      JOIN current_bindings b ON (b.workspace_id,b.group_id,b.agent_id)=(d.workspace_id,d.group_id,sender)
     WHERE d.session_id=device_session AND d.state='issued' AND l.token_hash=browser_hash
       AND l.federation_id IS NULL AND l.login_id<>s.login_id AND d.agent_id<>sender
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
