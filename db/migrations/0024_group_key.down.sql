-- Disable enrollment and keep the history in a populated deployment. An
-- empty lab can still exercise the complete SQLx rollback/re-upgrade cycle.
DO $$ BEGIN
    IF EXISTS (SELECT FROM quick_policies) OR EXISTS (SELECT FROM quick_participants) THEN
        RAISE EXCEPTION 'Cannot discard group access policies or participant history';
    END IF;
END $$;
DROP FUNCTION enroll_quick_participant(text,bytea,bytea,text,text,integer);
DROP FUNCTION quick_status(quick_policies,integer), quick_full(quick_policies,integer);
DROP VIEW quick_roster, current_communication_bindings;
DROP TABLE quick_admission, quick_participants, quick_group_keys, quick_policies;
DROP FUNCTION quick_enabled();
