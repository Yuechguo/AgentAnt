-- Removing a realm must never turn its outstanding grants into lab grants.
DO $$ BEGIN
    IF EXISTS (SELECT FROM federated_subjects) OR
       EXISTS (SELECT FROM owner_logins WHERE federation_id IS NOT NULL) THEN
        RAISE EXCEPTION 'Cannot discard federated mappings or login provenance';
    END IF;
END $$;
DROP POLICY trigger_realm ON workflow_triggers;
DROP POLICY workload_realm ON runtime_grants;
ALTER TABLE workflow_triggers DISABLE ROW LEVEL SECURITY;
ALTER TABLE runtime_grants DISABLE ROW LEVEL SECURITY;
ALTER TABLE workflow_triggers DROP COLUMN federation_id;
ALTER TABLE runtime_grants DROP COLUMN federation_id;
DROP POLICY session_realm ON sessions;
DROP POLICY login_realm ON owner_logins;
ALTER TABLE owner_logins DROP COLUMN federation_id;
DROP TABLE federated_subjects;
