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
