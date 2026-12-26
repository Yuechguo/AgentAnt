-- Never silently turn a followed source back into an ordinary snapshot.
DO $$ BEGIN
    IF EXISTS (SELECT FROM source_bindings WHERE follow_changes AND withdrawn_at IS NULL)
       OR EXISTS (SELECT FROM source_retirements) THEN
        RAISE EXCEPTION 'Reconcile followed sources and retirement history before downgrade';
    END IF;
END $$;
DROP FUNCTION propose_revision(uuid,uuid,text,text,text,jsonb);
DROP VIEW tracked_revisions;
DROP TABLE source_retirements;
ALTER TABLE source_bindings DROP COLUMN follow_changes;
