-- Silently discarding a nonempty ledger would lose execution fences and
-- approvals while leaving their messages in other people's inboxes.
DO $$
BEGIN
    IF EXISTS (SELECT FROM workflow_runs) OR EXISTS (SELECT FROM workflow_triggers)
       OR EXISTS (SELECT FROM runtime_grants) THEN
        RAISE EXCEPTION 'Reconcile and archive native workflows before downgrade';
    END IF;
END $$;
DROP FUNCTION admit_request(bytea,text,uuid);
ALTER FUNCTION admit_session_v1(bytea,text,uuid) RENAME TO admit_request;
DROP TABLE workflow_drafts, workflow_events, workflow_steps, workflow_runs, workflow_triggers, runtime_grants;
