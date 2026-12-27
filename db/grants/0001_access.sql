-- Applied after schema migrations. Only collaboration and notification run by default.
CREATE ROLE ant_proxy LOGIN;
CREATE ROLE ant_worker LOGIN;
CREATE ROLE ant_ingest NOLOGIN;
CREATE ROLE ant_jobs NOLOGIN;
REVOKE CREATE ON SCHEMA public FROM PUBLIC;

-- PostgreSQL requires an UPDATE privilege to lock a row. The proxy may lock
-- a person or task grant, but may not change it or grant itself eligibility.
GRANT SELECT, UPDATE (active) ON people TO ant_proxy;
GRANT SELECT ON login_proofs TO ant_proxy;
-- FOR SHARE also checks lock privileges on the named security-invoker view.
GRANT SELECT, UPDATE (active) ON current_members, current_bindings TO ant_proxy;
GRANT SELECT, UPDATE (revoked_at) ON current_logins, current_sessions TO ant_proxy;
GRANT SELECT, INSERT ON agents, identity_events, revocation_log TO ant_proxy;
GRANT SELECT, INSERT, UPDATE (policy_rev) ON collaboration_groups TO ant_proxy;
GRANT SELECT, INSERT, UPDATE (closed_at) ON invitations TO ant_proxy;
GRANT SELECT, INSERT, UPDATE (active) ON group_agents, group_members TO ant_proxy;
GRANT SELECT, INSERT, UPDATE (revoked_at) ON sessions, owner_logins TO ant_proxy;
GRANT SELECT, UPDATE (can_claim) ON task_agents TO ant_proxy;
ALTER TABLE people ENABLE ROW LEVEL SECURITY;
ALTER TABLE group_members ENABLE ROW LEVEL SECURITY;
ALTER TABLE group_agents ENABLE ROW LEVEL SECURITY;
ALTER TABLE sessions ENABLE ROW LEVEL SECURITY;
ALTER TABLE owner_logins ENABLE ROW LEVEL SECURITY;
ALTER TABLE task_agents ENABLE ROW LEVEL SECURITY;
CREATE POLICY lock_only ON people TO ant_proxy USING (true) WITH CHECK (false);
CREATE POLICY lock_only ON task_agents TO ant_proxy USING (true) WITH CHECK (false);
-- Keep UPDATE separate: a permissive FOR ALL policy would also let an
-- INSERT bypass the issue/add rules by creating an already revoked row.
CREATE POLICY read_members ON group_members FOR SELECT TO ant_proxy USING (true);
CREATE POLICY revoke_only ON group_members FOR UPDATE TO ant_proxy USING (true) WITH CHECK (NOT active);
CREATE POLICY add_member ON group_members FOR INSERT TO ant_proxy WITH CHECK (active);
CREATE POLICY read_bindings ON group_agents FOR SELECT TO ant_proxy USING (true);
CREATE POLICY revoke_only ON group_agents FOR UPDATE TO ant_proxy USING (true) WITH CHECK (NOT active);
CREATE POLICY add_binding ON group_agents FOR INSERT TO ant_proxy WITH CHECK (active);
CREATE POLICY read_sessions ON sessions FOR SELECT TO ant_proxy USING (true);
CREATE POLICY revoke_only ON sessions FOR UPDATE TO ant_proxy USING (true) WITH CHECK (revoked_at IS NOT NULL);
CREATE POLICY issue_session ON sessions FOR INSERT TO ant_proxy
    WITH CHECK (login_id IS NOT NULL AND revoked_at IS NULL);
CREATE POLICY read_logins ON owner_logins FOR SELECT TO ant_proxy USING (true);
CREATE POLICY revoke_only ON owner_logins FOR UPDATE TO ant_proxy USING (true) WITH CHECK (revoked_at IS NOT NULL);
CREATE POLICY issue_login ON owner_logins FOR INSERT TO ant_proxy WITH CHECK (revoked_at IS NULL);

GRANT SELECT, UPDATE (assignee_id, assignee_epoch, item_version, assignment_epoch, suspended_at) ON items TO ant_proxy;
GRANT SELECT, INSERT ON threads, thread_members TO ant_proxy;
GRANT SELECT ON readable_thread_members, readable_deliveries, readable_events TO ant_proxy;
GRANT SELECT, INSERT ON messages, deliveries, event_outbox TO ant_proxy;
GRANT INSERT ON audit_events TO ant_proxy;
GRANT SELECT, INSERT, UPDATE ON inbox_heads TO ant_proxy;
GRANT SELECT, INSERT, UPDATE (result) ON command_receipts TO ant_proxy;
GRANT SELECT (event_id, position, created_at, hinted_at), UPDATE (hinted_at) ON event_outbox TO ant_worker;
GRANT SELECT (receipt_id, expires_at), UPDATE (expires_at), DELETE ON command_receipts TO ant_worker;
ALTER TABLE command_receipts ENABLE ROW LEVEL SECURITY;
CREATE POLICY proxy_writes ON command_receipts TO ant_proxy USING (true);
CREATE POLICY purge_only ON command_receipts TO ant_worker USING (expires_at <= now()) WITH CHECK (false);
