DO $$ BEGIN
    IF EXISTS (SELECT FROM mail_automation WHERE evidence_run IS NOT NULL)
       OR EXISTS (SELECT FROM mail_processing WHERE evidence_run IS NOT NULL) THEN
        RAISE EXCEPTION 'Cannot discard evidence dependencies for approved processing';
    END IF;
END $$;
ALTER TABLE mail_processing DROP COLUMN evidence_run, DROP COLUMN evidence_asset;
ALTER TABLE mail_automation DROP COLUMN evidence_run, DROP COLUMN evidence_asset;
