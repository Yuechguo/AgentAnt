GRANT SELECT ON support_groups TO ant_proxy;
GRANT SELECT, INSERT, UPDATE (result) ON action_receipts TO ant_proxy;
GRANT SELECT (workspace_id,group_id,agent_id,membership_epoch,operation,request_id,created_at)
    ON audit_events TO ant_proxy;
