-- No evidence by default. A provisioner may nominate exactly one asset of
-- an exact run, not a search query, a mutable alias or an entire source.
ALTER TABLE mail_automation
    ADD COLUMN evidence_run uuid REFERENCES source_runs,
    ADD COLUMN evidence_asset text,
    ADD CONSTRAINT paired_approval_evidence CHECK (
        (evidence_run IS NULL) = (evidence_asset IS NULL)
        AND evidence_asset ~ '^[a-zA-Z0-9._:-]{1,128}$');

-- A retried operation may not change its input or drop a dependency by
-- reconfiguring the runtime, even if an administrator reuses the approval ID.
ALTER TABLE mail_processing
    ADD COLUMN evidence_run uuid REFERENCES source_runs,
    ADD COLUMN evidence_asset text,
    ADD CONSTRAINT paired_processing_evidence CHECK (
        (evidence_run IS NULL) = (evidence_asset IS NULL));
