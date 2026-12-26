-- Following an approved Git source authorizes change *previews*, never
-- additional readers, a new upload, an automatically published revision or
-- an arbitrary repository. Summary grants cannot be followed.
ALTER TABLE source_bindings ADD COLUMN follow_changes boolean NOT NULL DEFAULT false;
CREATE TABLE source_retirements (
    run_id uuid NOT NULL REFERENCES source_runs,
    asset_id text NOT NULL,
    preview_id uuid NOT NULL REFERENCES source_previews,
    retired_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (run_id,asset_id)
);
-- A deleted asset is removed from source_objects itself, on which all
-- projections (including pinned references and derived entries) depend.
-- A completed run cannot accept more batches.
CREATE VIEW tracked_revisions AS
    SELECT b.binding_id,b.generation,b.published,v.version,p.selected,g.policy_rev
      FROM source_bindings b JOIN source_catalog c USING(workspace_id,group_id,source_id)
      JOIN collaboration_groups g USING(workspace_id,group_id)
      JOIN published_versions v ON v.run_id=b.published
      JOIN source_runs r ON r.run_id=b.published
      JOIN source_previews p ON p.preview_id=r.preview_id
     WHERE c.mode='snapshot' AND b.follow_changes AND b.withdrawn_at IS NULL AND c.online
       AND c.owner_id=r.approved_by AND r.expires_at>clock_timestamp()
       AND NOT EXISTS (SELECT FROM source_withdrawals w WHERE w.binding_id=b.binding_id)
       AND NOT EXISTS (SELECT FROM source_readers x WHERE x.binding_id=b.binding_id
            AND NOT EXISTS (SELECT FROM source_audience y WHERE y.binding_id=b.binding_id
                            AND y.agent_id=x.agent_id AND y.membership_epoch=x.membership_epoch));

-- Called after locking the site credential, catalog row and binding.
-- Restrict the site role to this one transition; it cannot allocate an
-- approval, cancel a human request, or write into an unregistered source.
CREATE FUNCTION propose_revision(site uuid, binding uuid, base text, candidate text, digest text, items jsonb)
RETURNS uuid LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE tracked tracked_revisions%ROWTYPE; pending source_previews%ROWTYPE; result uuid;
BEGIN
    SELECT v.* INTO tracked FROM tracked_revisions v JOIN source_bindings b USING(binding_id)
      JOIN site_keys s USING(workspace_id,group_id,source_id)
     WHERE v.binding_id=binding AND s.site_id=site AND s.revoked_at IS NULL
       AND s.expires_at>clock_timestamp() AND v.version=base
       AND NOT EXISTS (SELECT FROM published_versions pv WHERE pv.workspace_id=b.workspace_id
              AND pv.group_id=b.group_id AND pv.source_id=b.source_id AND pv.version=candidate);
    IF NOT FOUND OR candidate !~ '^([0-9a-f]{40}|[0-9a-f]{64})$' OR digest !~ '^[0-9a-f]{64}$'
        OR jsonb_typeof(items)<>'array' OR jsonb_array_length(items)>128 THEN
        RETURN NULL;
    END IF;
    -- Even a syntactically valid new local file requires a manual preview.
    IF EXISTS (SELECT FROM jsonb_array_elements(items) i WHERE NOT EXISTS (
                SELECT FROM jsonb_array_elements(tracked.selected) a
                WHERE a->>'asset_id'=i->>'asset_id' AND a->>'kind'=i->>'kind')) THEN
        RETURN NULL;
    END IF;
    SELECT * INTO pending FROM source_previews
        WHERE binding_id=binding AND generation=tracked.generation AND previous_run=tracked.published;
    IF FOUND AND (pending.created_at>clock_timestamp()-interval '1 hour'
                  OR EXISTS (SELECT FROM source_runs r JOIN job_runs j USING(run_id)
                      WHERE r.preview_id=pending.preview_id AND j.state IN ('queued','uploading','staged','indexing'))) THEN
        IF pending.source_revision=candidate AND pending.manifest_digest=digest
            AND pending.policy_rev=tracked.policy_rev AND pending.selected=items THEN
            RETURN pending.preview_id;
        END IF;
        RETURN NULL;
    END IF;
    UPDATE source_bindings SET generation=generation+1
     WHERE binding_id=binding AND generation=tracked.generation AND published=tracked.published;
    IF NOT FOUND THEN RETURN NULL; END IF;
    INSERT INTO source_previews(binding_id,generation,policy_rev,previous_run,holder,
                                source_revision,manifest_digest,selected)
        VALUES (binding,tracked.generation+1,tracked.policy_rev,tracked.published,site,candidate,digest,items)
        RETURNING preview_id INTO result;
    -- A confirmed removal is a deny, not permission to upload a replacement.
    -- Keep the tombstone and delete only that old online copy atomically.
    WITH retired AS (
        INSERT INTO source_retirements(run_id,asset_id,preview_id)
            SELECT tracked.published,old->>'asset_id',result FROM jsonb_array_elements(tracked.selected) old
             WHERE NOT EXISTS (SELECT FROM jsonb_array_elements(items) i
                                WHERE i->>'asset_id'=old->>'asset_id')
        ON CONFLICT DO NOTHING RETURNING run_id,asset_id
    )
    DELETE FROM source_objects o USING retired d WHERE (o.run_id,o.asset_id)=(d.run_id,d.asset_id);
    RETURN result;
END $$;
REVOKE EXECUTE ON FUNCTION propose_revision(uuid,uuid,text,text,text,jsonb) FROM PUBLIC;
