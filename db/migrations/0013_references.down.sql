DO $$
BEGIN
    IF EXISTS (SELECT FROM mail_pins) THEN
        RAISE EXCEPTION 'An older reader cannot safely interpret protected mail';
    END IF;
END $$;
DROP VIEW permitted_events,permitted_mail_authors,permitted_deliveries;
DROP VIEW readable_events,readable_deliveries;
ALTER VIEW thread_events RENAME TO readable_events;
ALTER VIEW thread_deliveries RENAME TO readable_deliveries;
ALTER TABLE event_outbox DROP COLUMN protected_message;
DROP FUNCTION pins_visible(mail_pins,text,bigint);
DROP TABLE mail_pins;
DROP VIEW visible_assets;
