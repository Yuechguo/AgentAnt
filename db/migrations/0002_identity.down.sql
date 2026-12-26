-- Only for an empty, disposable database. Never drop revocation evidence in service.
DROP VIEW current_sessions;
DROP VIEW current_logins;
DROP VIEW current_bindings;
DROP VIEW current_members;
DROP TABLE revocation_log;
DROP TABLE identity_events;
DROP TABLE invitations;
-- This index uses only G0 columns and would otherwise survive a rollback to 0001.
DROP INDEX sessions_by_binding;
ALTER TABLE sessions DROP COLUMN login_id, DROP COLUMN session_id;
DROP TABLE owner_logins;
DROP TABLE login_proofs;
ALTER TABLE items DROP COLUMN suspended_at;
ALTER TABLE group_agents
    DROP COLUMN owner_epoch,
    DROP CONSTRAINT group_agents_workspace_id_agent_id_owner_id_fkey;
DROP TABLE group_members;
DROP TABLE collaboration_groups;
DROP TABLE agents;
DROP TABLE people;
