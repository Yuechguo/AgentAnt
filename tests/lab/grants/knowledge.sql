CREATE ROLE ant_ingest LOGIN;
GRANT EXECUTE ON FUNCTION source_member(uuid,text,bigint) TO ant_proxy,ant_ingest;
GRANT SELECT ON tracked_revisions TO ant_ingest;
GRANT EXECUTE ON FUNCTION propose_revision(uuid,uuid,text,text,text,jsonb) TO ant_ingest;
GRANT SELECT ON source_reader_revocations TO ant_proxy,ant_ingest;
GRANT SELECT ON source_catalog,source_bindings,source_readers,source_previews,source_runs,
    current_previews,source_progress,source_audience,readable_assets,published_versions,
    source_withdrawals TO ant_proxy;
GRANT INSERT ON source_bindings,source_readers,source_previews,source_runs,source_withdrawals TO ant_proxy;
GRANT UPDATE (generation,withdrawn_at) ON source_bindings TO ant_proxy;
GRANT UPDATE (cancelled_at) ON source_runs TO ant_proxy;

GRANT SELECT ON source_catalog,source_bindings,source_previews,source_runs,source_audience,site_keys,
    current_previews,active_uploads,source_withdrawals TO ant_ingest;
GRANT UPDATE (published) ON source_bindings TO ant_ingest;
GRANT UPDATE (lease_epoch,lease_until,holder,source_revision,manifest_digest,selected)
    ON source_previews TO ant_ingest;
GRANT SELECT, INSERT ON published_versions TO ant_ingest;
GRANT SELECT, INSERT, UPDATE (result) ON ingest_calls TO ant_ingest;
GRANT SELECT, INSERT, DELETE ON source_objects TO ant_ingest;
GRANT SELECT, UPDATE (state,lease_epoch,lease_until,attempts,ready_at,last_failure) ON job_runs TO ant_ingest;
GRANT SELECT, INSERT, UPDATE (finished_at,outcome) ON job_attempts TO ant_ingest;
GRANT SELECT, UPDATE (received_epoch) ON job_batches TO ant_ingest;
GRANT SELECT, INSERT, DELETE ON job_resources TO ant_ingest;
GRANT SELECT, INSERT ON job_results TO ant_ingest;
-- Keep the synthetic scheduler and the import scheduler independent.
ALTER TABLE job_runs ENABLE ROW LEVEL SECURITY;
CREATE POLICY test_queue ON job_runs TO ant_jobs USING (purpose='test') WITH CHECK (purpose='test');
CREATE POLICY import_queue ON job_runs TO ant_ingest USING (purpose='ingest') WITH CHECK (purpose='ingest');
DO $$
DECLARE tbl text;
BEGIN
    FOREACH tbl IN ARRAY ARRAY['job_attempts','job_batches','job_resources','job_results'] LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',tbl);
        EXECUTE format('CREATE POLICY own_runs ON %I TO ant_jobs,ant_ingest
            USING (run_id IN (SELECT run_id FROM job_runs))',tbl);
    END LOOP;
END $$;
-- Separate catalog administration from both application processes. Locking
-- is allowed; only the fixture issuer may change simulated upstream rights.
ALTER TABLE source_catalog ENABLE ROW LEVEL SECURITY;
GRANT UPDATE (online) ON source_catalog TO ant_ingest,ant_proxy;
CREATE POLICY catalog_lock ON source_catalog TO ant_ingest,ant_proxy USING (true) WITH CHECK (false);
-- Row locks on site_keys serialize a credential change with the final write.
ALTER TABLE site_keys ENABLE ROW LEVEL SECURITY;
GRANT UPDATE (revoked_at) ON site_keys TO ant_ingest;
CREATE POLICY key_lock ON site_keys TO ant_ingest USING (true) WITH CHECK (false);

INSERT INTO source_catalog (workspace_id,group_id,source_id,owner_id,mode,granted_agents)
VALUES ('lab','pd-routing','git-methods','user-a','snapshot',ARRAY['route-a','cache-b','review-c']),
       ('lab','pd-routing','svc-results','user-b','summary',ARRAY['route-a','cache-b']);
