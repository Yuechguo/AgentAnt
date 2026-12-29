DO $$ BEGIN
    IF EXISTS (SELECT FROM signed_request_nonces WHERE expires_at>clock_timestamp()) THEN
        RAISE EXCEPTION 'Drain signed traffic and wait for all replay windows before downgrade';
    END IF;
END $$;
DROP FUNCTION admit_request(bytea,bytea,text,uuid);
DROP TABLE signed_request_nonces;
