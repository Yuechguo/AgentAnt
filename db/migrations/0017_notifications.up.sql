-- The worker can already claim pending event IDs. Only this owner-rights
-- projection may join them to a binding. Use the immutable epoch (including
-- revoked bindings), never a fresh lookup of today's agent by name.
CREATE VIEW pending_wakeups WITH (security_barrier=true) AS
    SELECT e.event_id,
           sha256('ant-wakeup-v1:'::bytea || uuid_send(b.view_id)) AS route
      FROM event_outbox e JOIN group_agents b
           USING (workspace_id,group_id,agent_id,membership_epoch)
     WHERE e.hinted_at IS NULL;
REVOKE ALL ON pending_wakeups FROM PUBLIC;
