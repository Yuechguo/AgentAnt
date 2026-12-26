-- No privilege to enroll a support group or a publisher. The worker
-- cannot read any of the private or internal source tables.
GRANT SELECT ON triage_publishers, live_triage_releases, live_expert_policies,
    live_expert_pairs, live_expert_questions, eligible_expert_cases TO ant_proxy;
GRANT SELECT, INSERT (workspace_id,group_id,origin_group_id,source_id,agent_id,membership_epoch,
    asset_id,version,binding_id,run_id,digest,public_case,expires_at),
    UPDATE (stopped_at) ON triage_releases TO ant_proxy;
GRANT SELECT, INSERT (workspace_id,group_id,policy_id,quota,expires_at),
    UPDATE (stopped_at) ON expert_exposures TO ant_proxy;
GRANT SELECT, INSERT (workspace_id,group_id,admin_id,admin_epoch,expert_id,expert_epoch,service,
    scope,dataset,quota,ttl_seconds,expires_at), UPDATE (revoked_at) ON expert_policies TO ant_proxy;
GRANT SELECT, INSERT ON triage_readers, expert_requesters, expert_audience TO ant_proxy;
GRANT SELECT, INSERT (workspace_id,group_id,question_id,thread_id,reply_to,
    policy_id,exposure_id,requester_id,requester_epoch,product_version,question),
    UPDATE (reviewed_at,release_id) ON expert_questions TO ant_proxy;

-- Separate people and bindings. No new token, login, group or agent is
-- attached to the original user-a/b/c. Nothing is open by default.
INSERT INTO people (workspace_id,owner_id) VALUES
    ('lab','support-admin'), ('lab','support-expert'), ('lab','fde-d'), ('lab','fde-e'),
    ('lab','case-owner');
INSERT INTO agents (workspace_id,agent_id,owner_id) VALUES
    ('lab','support-admin','support-admin'), ('lab','support-expert','support-expert'),
    ('lab','fde-d','fde-d'), ('lab','fde-e','fde-e'), ('lab','case-owner','case-owner');
INSERT INTO collaboration_groups (workspace_id,group_id)
    VALUES ('lab','fde-support'), ('lab','triage-core');
INSERT INTO support_groups VALUES ('lab','fde-support');
INSERT INTO group_members (workspace_id,group_id,owner_id,owner_epoch,role) VALUES
    ('lab','fde-support','support-admin',1,'owner'), ('lab','fde-support','support-expert',1,'member'),
    ('lab','fde-support','fde-d',1,'member'), ('lab','fde-support','fde-e',1,'member'),
    ('lab','triage-core','case-owner',1,'owner');
INSERT INTO group_agents (workspace_id,group_id,agent_id,membership_epoch,owner_id)
    SELECT workspace_id,group_id,owner_id,1,owner_id FROM group_members
     WHERE workspace_id='lab' AND group_id IN ('fde-support','triage-core');
INSERT INTO source_catalog (workspace_id,group_id,source_id,owner_id,mode,granted_agents)
    VALUES ('lab','triage-core','triage-internal','case-owner','snapshot',ARRAY['case-owner']);
INSERT INTO triage_publishers
    (workspace_id,group_id,origin_group_id,source_id,agent_id,membership_epoch)
    VALUES ('lab','fde-support','triage-core','triage-internal','case-owner',1);
