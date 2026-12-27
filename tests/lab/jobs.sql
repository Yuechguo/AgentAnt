-- One trusted, synthetic scheduler. No collaboration, notification or identity
-- grants. The proxy and notification worker receive no access to these tables.
-- Only the isolated fixture runs the job and knowledge import clients.
ALTER ROLE ant_jobs LOGIN;
ALTER ROLE ant_ingest LOGIN;
GRANT SELECT, INSERT (run_id,manifest_digest,batch_count),
    UPDATE (state,lease_epoch,lease_until,attempts,ready_at,last_failure)
    ON job_runs TO ant_jobs;
GRANT SELECT, INSERT (run_id,lease_epoch,holder,phase), UPDATE (finished_at,outcome)
    ON job_attempts TO ant_jobs;
GRANT SELECT, INSERT (run_id,batch_no,digest), UPDATE (received_epoch)
    ON job_batches TO ant_jobs;
GRANT SELECT, INSERT (run_id,lease_epoch), DELETE ON job_resources TO ant_jobs;
GRANT SELECT, INSERT (run_id,lease_epoch) ON job_results TO ant_jobs;
