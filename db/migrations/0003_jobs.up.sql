-- D29 synthetic work only. No collaboration identities, credentials, paths or
-- bodies. A run is itself the queue entry: staging makes its index phase ready.
CREATE TABLE job_runs (
    run_id uuid PRIMARY KEY,
    manifest_digest text NOT NULL CHECK (manifest_digest ~ '^[0-9a-f]{64}$'),
    batch_count integer NOT NULL CHECK (batch_count BETWEEN 0 AND 128),
    state text NOT NULL DEFAULT 'queued' CHECK (state IN
        ('queued','uploading','staged','indexing','published','failed','needs_review','cancelled')),
    lease_epoch bigint NOT NULL DEFAULT 0 CHECK (lease_epoch >= 0),
    lease_until timestamptz,
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 3),
    ready_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    last_failure text CHECK (last_failure IN ('lease_expired','source_unavailable','permission_denied',
        'revision_changed','integrity','invalid_input','outcome_unknown')),
    CHECK ((state IN ('uploading','indexing')) = (lease_until IS NOT NULL)),
    CHECK (lease_until IS NULL OR (attempts > 0 AND lease_epoch > 0))
);
CREATE INDEX job_ready ON job_runs (state,ready_at,run_id) WHERE state IN ('queued','staged');
CREATE INDEX job_expiry ON job_runs (state,lease_until,run_id) WHERE lease_until IS NOT NULL;

-- The epoch never resets, even when the retry budget resets at the phase boundary.
CREATE TABLE job_attempts (
    run_id uuid NOT NULL REFERENCES job_runs,
    lease_epoch bigint NOT NULL CHECK (lease_epoch > 0),
    holder uuid NOT NULL,
    phase text NOT NULL CHECK (phase IN ('uploading','indexing')),
    started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    finished_at timestamptz,
    outcome text CHECK (outcome IN ('staged','published','cancelled','lease_expired',
        'source_unavailable','permission_denied','revision_changed','integrity','invalid_input','outcome_unknown')),
    PRIMARY KEY (run_id,lease_epoch),
    CHECK ((outcome IS NULL) = (finished_at IS NULL))
);
CREATE UNIQUE INDEX job_one_attempt ON job_attempts (run_id) WHERE outcome IS NULL;
CREATE UNIQUE INDEX job_one_completion ON job_attempts (run_id,phase) WHERE outcome IN ('staged','published');

-- Allocate exactly the expected slots up front. Only receipt provenance can
-- change; a new lease resumes this ledger, not the previous worker's cursor.
CREATE TABLE job_batches (
    run_id uuid NOT NULL REFERENCES job_runs,
    batch_no integer NOT NULL CHECK (batch_no BETWEEN 0 AND 127),
    digest text NOT NULL CHECK (digest ~ '^[0-9a-f]{64}$'),
    received_epoch bigint,
    PRIMARY KEY (run_id,batch_no),
    FOREIGN KEY (run_id,received_epoch) REFERENCES job_attempts
);

-- Each synthetic index attempt writes to its own private location. A retention
-- hold belongs to the archive owner; the scheduler cannot shorten it.
CREATE TABLE job_resources (
    run_id uuid NOT NULL,
    lease_epoch bigint NOT NULL,
    resource_id uuid NOT NULL DEFAULT gen_random_uuid() UNIQUE,
    retain_until timestamptz,
    PRIMARY KEY (run_id,lease_epoch),
    FOREIGN KEY (run_id,lease_epoch) REFERENCES job_attempts
);

-- A synthetic pointer only, never an asset or a grant. Deleting a referenced
-- resource is forbidden even if the reconciler makes a mistake.
CREATE TABLE job_results (
    run_id uuid PRIMARY KEY,
    lease_epoch bigint NOT NULL,
    published_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    FOREIGN KEY (run_id,lease_epoch) REFERENCES job_resources
);
