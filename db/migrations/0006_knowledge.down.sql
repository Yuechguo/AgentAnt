DO $$
BEGIN
    IF EXISTS (SELECT FROM source_bindings) OR EXISTS (SELECT FROM source_withdrawals)
        OR EXISTS (SELECT FROM site_keys) OR EXISTS (SELECT FROM job_runs WHERE purpose='ingest') THEN
        RAISE EXCEPTION 'Drain and preserve source approvals and withdrawal fences before downgrade';
    END IF;
END $$;
DROP VIEW readable_assets,active_uploads,current_previews,source_audience,source_progress;
DROP FUNCTION source_member(uuid,text,bigint);
DROP TRIGGER reconcile_readers ON source_catalog;
DROP FUNCTION reconcile_source_readers();
DROP TABLE source_reader_revocations;
DROP TRIGGER cancel_source ON source_runs;
DROP TRIGGER schedule_source ON source_runs;
DROP FUNCTION cancel_source_run(),schedule_source_run();
DROP TABLE ingest_calls,source_withdrawals,published_versions,source_objects,source_runs,
    source_previews,source_readers,source_bindings,site_keys,source_catalog;
ALTER TABLE job_runs DROP COLUMN purpose;
