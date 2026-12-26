-- A previous reader would treat a revoked delivery as queued and lose
-- generation fences. Only reverse an unused, direct-history lab upgrade.
DO $$
BEGIN
    IF EXISTS (SELECT FROM deliveries WHERE state <> 'queued')
       OR EXISTS (SELECT FROM device_offsets)
       OR EXISTS (SELECT FROM mail_processing)
       OR EXISTS (SELECT FROM mail_automation) THEN
        RAISE EXCEPTION 'Cannot downgrade a mailbox with receipt or automation state';
    END IF;
END $$;
DROP TABLE mail_attempts;
DROP TABLE mail_processing;
DROP TABLE mail_automation;
DROP TABLE inbox_pages;
DROP TABLE device_offsets;
DROP INDEX thread_history;
DROP INDEX deliveries_pending;
ALTER TABLE deliveries
    DROP COLUMN closed_at,
    DROP COLUMN read_at,
    DROP COLUMN received_at,
    DROP COLUMN state;
