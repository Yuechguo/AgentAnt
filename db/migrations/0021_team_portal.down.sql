DO $$ BEGIN
    IF EXISTS (SELECT FROM team_join_requests) OR EXISTS (SELECT FROM group_creation_grants) THEN
        RAISE EXCEPTION 'Reconcile and archive team approvals and creation grants before downgrade';
    END IF;
END $$;
DROP TABLE group_grant_closures, group_creation_grants, team_join_requests;
