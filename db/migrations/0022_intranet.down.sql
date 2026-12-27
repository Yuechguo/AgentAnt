-- Persistent intranet deployments have mode-specific grants and cannot be
-- converted into a lab realm by reversing a migration.
DO $$ BEGIN
    IF EXISTS (SELECT FROM intranet_passwords) OR EXISTS (SELECT FROM intranet_devices)
       OR EXISTS (SELECT FROM pg_policy WHERE polrelid='people'::regclass AND polname='intranet_signup') THEN
        RAISE EXCEPTION 'Cannot discard intranet accounts, devices or enrollment policy';
    END IF;
END $$;
DROP FUNCTION allow_device_listener(bytea,uuid,text,text,text,integer);
ALTER TABLE mail_automation DROP COLUMN listener_request, DROP COLUMN listener_answer;
DROP TABLE intranet_devices, intranet_admission, intranet_passwords;
