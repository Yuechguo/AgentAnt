-- The registry cannot edit a published descriptor or grant MEMDB access.
-- Notification workers, collectors and runtime credentials get no SQL grants.
GRANT SELECT, INSERT (workspace_id,group_id,agent_id,membership_epoch,role,capability,version,
    kind,mode,description,input_schema,output_schema,hourly_limit,replay_safe,asset,group_discovery),
    UPDATE (heartbeat_at,accepting,load,withdrawn_at) ON registry_services TO ant_proxy;
GRANT SELECT, INSERT (workspace_id,group_id,service_id,requester_id,requester_epoch,permission,initial,status),
    UPDATE (status) ON registry_access TO ant_proxy;
GRANT SELECT, INSERT, UPDATE (window_start,used) ON registry_quota TO ant_proxy;
GRANT SELECT ON live_registry TO ant_proxy;
