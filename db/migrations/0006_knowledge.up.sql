-- This registry models the source authority in the isolated lab. A regular
-- group owner cannot nominate a path, server, reader or credential here.
CREATE TABLE source_catalog (
    workspace_id text NOT NULL, group_id text NOT NULL, source_id text NOT NULL
        CHECK (source_id NOT IN ('library','triage-fde')),
    owner_id text NOT NULL, mode text NOT NULL CHECK (mode IN ('snapshot','summary')),
    online boolean NOT NULL DEFAULT true,
    granted_agents text[] NOT NULL,
    PRIMARY KEY (workspace_id,group_id,source_id),
    FOREIGN KEY (workspace_id,group_id) REFERENCES collaboration_groups,
    FOREIGN KEY (workspace_id,owner_id) REFERENCES people
);
CREATE TABLE site_keys (
    site_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id text NOT NULL, group_id text NOT NULL, source_id text NOT NULL,
    token_hash bytea NOT NULL UNIQUE CHECK (octet_length(token_hash)=32),
    expires_at timestamptz NOT NULL, revoked_at timestamptz,
    FOREIGN KEY (workspace_id,group_id,source_id) REFERENCES source_catalog
);
CREATE TABLE source_bindings (
    binding_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id text NOT NULL, group_id text NOT NULL, source_id text NOT NULL,
    task_id text, generation bigint NOT NULL DEFAULT 0,
    published uuid, withdrawn_at timestamptz,
    FOREIGN KEY (workspace_id,group_id,source_id) REFERENCES source_catalog
);
CREATE UNIQUE INDEX live_binding ON source_bindings (workspace_id,group_id,source_id)
    WHERE withdrawn_at IS NULL;
CREATE TABLE source_readers (
    binding_id uuid NOT NULL REFERENCES source_bindings,
    agent_id text NOT NULL, membership_epoch bigint NOT NULL, mail_grant_id uuid,
    PRIMARY KEY (binding_id,agent_id)
);
-- Record a definite online denial once per pinned reader. Losing contact
-- hides results immediately, but is not proof of revocation. A later
-- upstream grant must never reactivate the withdrawn reader of an old run.
CREATE TABLE source_reader_revocations (
    binding_id uuid NOT NULL, agent_id text NOT NULL,
    membership_epoch bigint NOT NULL, revoked_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (binding_id,agent_id),
    FOREIGN KEY (binding_id,agent_id) REFERENCES source_readers
);
CREATE FUNCTION reconcile_source_readers() RETURNS trigger LANGUAGE plpgsql
    SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
    INSERT INTO source_reader_revocations (binding_id,agent_id,membership_epoch)
        SELECT r.binding_id,r.agent_id,r.membership_epoch
          FROM source_bindings b JOIN source_readers r USING (binding_id)
         WHERE (b.workspace_id,b.group_id,b.source_id)=(NEW.workspace_id,NEW.group_id,NEW.source_id)
           AND b.withdrawn_at IS NULL AND NOT (r.agent_id=ANY(NEW.granted_agents))
    ON CONFLICT DO NOTHING;
    RETURN NEW;
END $$;
REVOKE EXECUTE ON FUNCTION reconcile_source_readers() FROM PUBLIC;
CREATE TRIGGER reconcile_readers AFTER UPDATE OF granted_agents, online ON source_catalog
    FOR EACH ROW WHEN (NEW.online AND NEW.mode='snapshot') EXECUTE FUNCTION reconcile_source_readers();
CREATE TABLE source_previews (
    preview_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    binding_id uuid NOT NULL REFERENCES source_bindings, generation bigint NOT NULL,
    policy_rev bigint NOT NULL, previous_run uuid, created_at timestamptz NOT NULL DEFAULT now(),
    lease_epoch bigint NOT NULL DEFAULT 0, holder uuid REFERENCES site_keys, lease_until timestamptz,
    source_revision text, manifest_digest text CHECK (manifest_digest ~ '^[0-9a-f]{64}$'),
    selected jsonb CHECK (jsonb_typeof(selected)='array' AND jsonb_array_length(selected)<=128),
    UNIQUE (binding_id,generation),
    CHECK ((manifest_digest IS NULL)=(source_revision IS NULL)
        AND (selected IS NULL)=(source_revision IS NULL))
);
ALTER TABLE job_runs ADD COLUMN purpose text NOT NULL DEFAULT 'test' CHECK (purpose IN ('test','ingest'));
CREATE TABLE source_runs (
    run_id uuid PRIMARY KEY DEFAULT gen_random_uuid() REFERENCES job_runs DEFERRABLE INITIALLY DEFERRED,
    preview_id uuid NOT NULL UNIQUE REFERENCES source_previews,
    approved_by text NOT NULL, expires_at timestamptz NOT NULL, cancelled_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE source_bindings ADD FOREIGN KEY (published) REFERENCES source_runs;
CREATE TABLE source_objects (
    run_id uuid NOT NULL REFERENCES source_runs, batch_no integer NOT NULL,
    asset_id text NOT NULL, kind text NOT NULL CHECK (kind IN ('method','counterexample','skill','summary')),
    locator text NOT NULL, digest text NOT NULL,
    body text NOT NULL CHECK (octet_length(body) BETWEEN 1 AND 262144),
    CHECK (digest=encode(sha256(convert_to(body,'UTF8')),'hex')),
    PRIMARY KEY (run_id,batch_no), UNIQUE (run_id,asset_id),
    FOREIGN KEY (run_id,batch_no) REFERENCES job_batches
);
-- A revision, once published, cannot be rebound to a new run or audience.
CREATE TABLE published_versions (
    workspace_id text NOT NULL, group_id text NOT NULL, source_id text NOT NULL,
    version text NOT NULL, run_id uuid UNIQUE NOT NULL REFERENCES source_runs,
    PRIMARY KEY (workspace_id,group_id,source_id,version)
);
CREATE TABLE source_withdrawals (
    binding_id uuid PRIMARY KEY, request_id uuid NOT NULL,
    withdrawn_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE ingest_calls (
    site_id uuid NOT NULL REFERENCES site_keys, action text NOT NULL,
    key_hash bytea NOT NULL CHECK (octet_length(key_hash)=32),
    payload_hash bytea NOT NULL CHECK (octet_length(payload_hash)=32),
    result jsonb, created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (site_id,action,key_hash)
);

-- These two triggers cross the scheduler boundary. Public service roles
-- never obtain general job-table privileges or supply the expected slots.
CREATE FUNCTION schedule_source_run() RETURNS trigger LANGUAGE plpgsql
    SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE entries jsonb; digest text;
BEGIN
    SELECT p.selected,p.manifest_digest INTO STRICT entries,digest
    FROM source_previews p JOIN source_bindings b USING (binding_id,generation)
      JOIN collaboration_groups g USING (workspace_id,group_id)
    WHERE p.preview_id=NEW.preview_id AND p.policy_rev=g.policy_rev
      AND b.withdrawn_at IS NULL AND NOT EXISTS (SELECT FROM source_withdrawals x WHERE x.binding_id=b.binding_id)
      AND p.manifest_digest IS NOT NULL AND p.previous_run IS NOT DISTINCT FROM b.published;
    INSERT INTO job_runs(run_id,manifest_digest,batch_count,purpose)
        VALUES (NEW.run_id,digest,jsonb_array_length(entries),'ingest');
    INSERT INTO job_batches(run_id,batch_no,digest)
        SELECT NEW.run_id,n-1,entry->>'digest' FROM jsonb_array_elements(entries)
        WITH ORDINALITY AS e(entry,n);
    RETURN NEW;
END $$;
CREATE TRIGGER schedule_source AFTER INSERT ON source_runs
    FOR EACH ROW EXECUTE FUNCTION schedule_source_run();
CREATE FUNCTION cancel_source_run() RETURNS trigger LANGUAGE plpgsql
    SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
    UPDATE job_runs SET state='cancelled',lease_until=NULL WHERE run_id=OLD.run_id
        AND purpose='ingest' AND state IN ('queued','uploading','staged','indexing');
    IF NOT FOUND THEN RAISE EXCEPTION 'Run is terminal'; END IF;
    UPDATE job_attempts SET outcome='cancelled',finished_at=clock_timestamp()
        WHERE run_id=OLD.run_id AND outcome IS NULL;
    RETURN NEW;
END $$;
CREATE TRIGGER cancel_source BEFORE UPDATE OF cancelled_at ON source_runs
    FOR EACH ROW WHEN (OLD.cancelled_at IS NULL AND NEW.cancelled_at IS NOT NULL)
    EXECUTE FUNCTION cancel_source_run();
REVOKE EXECUTE ON FUNCTION schedule_source_run(),cancel_source_run() FROM PUBLIC;

CREATE VIEW source_progress AS
    SELECT r.run_id,p.binding_id,j.state,p.source_revision AS version,j.last_failure,
           coalesce(jsonb_agg(jsonb_build_object('batch_no',b.batch_no,'digest',b.digest)
              ORDER BY b.batch_no) FILTER (WHERE b.received_epoch IS NOT NULL),'[]') AS received,
           coalesce(jsonb_agg(b.batch_no ORDER BY b.batch_no) FILTER
              (WHERE b.batch_no IS NOT NULL AND b.received_epoch IS NULL),'[]') AS missing
    FROM source_runs r JOIN source_previews p USING (preview_id) JOIN job_runs j USING (run_id)
      LEFT JOIN job_batches b USING (run_id)
    GROUP BY r.run_id,p.binding_id,j.state,p.source_revision,j.last_failure;

-- Identity data is not available to the ingest process. It sees only
-- already approved, current audience members, never session or login proofs.
-- current_bindings uses security_invoker. A nested view alone would still
-- require granting the collector the underlying people and revocation tables.
CREATE FUNCTION source_member(binding uuid, reader text, epoch bigint) RETURNS boolean
    LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
    SELECT EXISTS (
        SELECT FROM source_readers a JOIN source_bindings b USING(binding_id)
          JOIN current_bindings m USING(workspace_id,group_id,agent_id,membership_epoch)
         WHERE a.binding_id=binding AND a.agent_id=reader AND a.membership_epoch=epoch)
$$;
REVOKE EXECUTE ON FUNCTION source_member(uuid,text,bigint) FROM PUBLIC;
CREATE VIEW source_audience AS
    SELECT b.workspace_id,b.group_id,b.source_id,b.binding_id,b.task_id,c.mode,
           a.agent_id,a.membership_epoch
      FROM source_bindings b JOIN source_catalog c USING (workspace_id,group_id,source_id)
      JOIN source_readers a USING (binding_id)
     WHERE source_member(b.binding_id,a.agent_id,a.membership_epoch)
       AND b.withdrawn_at IS NULL AND NOT EXISTS (
               SELECT FROM source_withdrawals w WHERE w.binding_id=b.binding_id)
       AND NOT EXISTS (SELECT FROM source_reader_revocations d
                         WHERE (d.binding_id,d.agent_id)=(a.binding_id,a.agent_id))
       AND (c.mode='summary' OR (c.online AND a.agent_id=ANY(c.granted_agents)))
       AND (b.task_id IS NULL OR EXISTS (SELECT FROM task_agents t WHERE
          (t.workspace_id,t.group_id,t.task_id,t.agent_id,t.membership_epoch,t.mail_grant_id)=
          (b.workspace_id,b.group_id,b.task_id,a.agent_id,a.membership_epoch,a.mail_grant_id)));

-- Gate every step, not only claim. A late attempt may finish neither
-- uploading nor indexing after approval loss or a newer preview.
CREATE VIEW current_previews AS
    SELECT p.*,b.workspace_id,b.group_id,b.source_id,c.mode
      FROM source_previews p JOIN source_bindings b USING (binding_id,generation)
      JOIN collaboration_groups g USING (workspace_id,group_id)
      JOIN source_catalog c USING (workspace_id,group_id,source_id)
     WHERE b.withdrawn_at IS NULL AND p.policy_rev=g.policy_rev AND c.online
       AND p.previous_run IS NOT DISTINCT FROM b.published
       AND EXISTS (SELECT FROM source_readers a WHERE a.binding_id=b.binding_id)
       AND NOT EXISTS (SELECT FROM source_readers a WHERE a.binding_id=b.binding_id
           AND NOT EXISTS (SELECT FROM source_audience m WHERE
             (m.binding_id,m.agent_id,m.membership_epoch)=(b.binding_id,a.agent_id,a.membership_epoch)));
CREATE VIEW active_uploads AS
    SELECT r.run_id,p.* FROM source_runs r JOIN current_previews p USING (preview_id)
    JOIN source_catalog c USING (workspace_id,group_id,source_id)
    WHERE r.expires_at>clock_timestamp() AND r.cancelled_at IS NULL AND r.approved_by=c.owner_id;

CREATE VIEW readable_assets WITH (security_barrier=true) AS
    SELECT a.workspace_id,a.group_id,a.agent_id,a.membership_epoch,a.source_id,
           o.asset_id,v.version,o.kind,o.digest,o.body,o.locator,b.binding_id,r.run_id
      FROM source_audience a JOIN source_bindings b USING (binding_id)
      JOIN published_versions v ON (v.workspace_id,v.group_id,v.source_id,v.run_id)=
         (b.workspace_id,b.group_id,b.source_id,b.published)
      JOIN source_runs r ON r.run_id=v.run_id
      JOIN source_objects o ON o.run_id=r.run_id
      JOIN job_results j ON j.run_id=r.run_id
     WHERE r.expires_at>clock_timestamp() AND r.cancelled_at IS NULL;
