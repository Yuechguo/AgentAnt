DO $$
BEGIN
    IF EXISTS (SELECT FROM action_receipts) OR EXISTS (SELECT FROM support_groups)
       OR EXISTS (SELECT FROM messages WHERE asset_refs<>'[]' OR context_refs<>'[]') THEN
        RAISE EXCEPTION 'Reverting would discard access rules or command receipts';
    END IF;
END $$;
ALTER TABLE messages DROP COLUMN context_refs, DROP COLUMN asset_refs;
DROP INDEX audit_lookup;
DROP TABLE action_receipts, support_groups;
