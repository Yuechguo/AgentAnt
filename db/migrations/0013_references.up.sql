-- Search, cards and mail all operate on exact, currently readable pins.
-- Library assets have their own dependency/approval projection.
CREATE VIEW visible_assets AS
    SELECT a.workspace_id,a.group_id,a.agent_id,a.membership_epoch,a.source_id,
           a.asset_id,a.version,a.kind,a.digest,a.body,a.locator,a.binding_id,a.run_id,b.task_id
      FROM readable_assets a JOIN source_bindings b USING (binding_id)
    UNION ALL
    SELECT workspace_id,group_id,agent_id,membership_epoch,source_id,asset_id,
           version,kind,digest,body,locator,binding_id,run_id,NULL::text
      FROM readable_library;

-- Carry forward the dependency set of an explicit reply, not the body.
-- The bound keeps a very deep thread from creating unbounded read work.
CREATE TABLE mail_pins (
    workspace_id text NOT NULL, group_id text NOT NULL, message_id uuid NOT NULL,
    task_id text, assets jsonb NOT NULL, cards jsonb NOT NULL,
    PRIMARY KEY(workspace_id,group_id,message_id),
    FOREIGN KEY(workspace_id,group_id,message_id) REFERENCES messages,
    CHECK (jsonb_array_length(assets)+jsonb_array_length(cards) BETWEEN 1 AND 64)
);
CREATE FUNCTION pins_visible(p mail_pins, reader text, epoch bigint) RETURNS boolean
    LANGUAGE plpgsql STABLE SET search_path=pg_catalog,public AS $$
BEGIN
    RETURN NOT EXISTS (
        SELECT FROM jsonb_to_recordset(p.assets) AS x(source_id text,asset_id text,version text)
        WHERE NOT EXISTS (SELECT FROM visible_assets a
          WHERE (a.workspace_id,a.group_id,a.agent_id,a.membership_epoch,a.source_id,a.asset_id,a.version)
              =(p.workspace_id,p.group_id,reader,epoch,x.source_id,x.asset_id,x.version)
            AND (a.task_id IS NULL OR a.task_id=p.task_id)))
      AND NOT EXISTS (
        SELECT FROM jsonb_to_recordset(p.cards) AS x(id text,version bigint)
        WHERE NOT EXISTS (SELECT FROM readable_contexts c
          WHERE (c.workspace_id,c.group_id,c.agent_id,c.membership_epoch,c.task_id,c.context_id,c.version)
              =(p.workspace_id,p.group_id,reader,epoch,p.task_id,x.id,x.version)));
END $$;

ALTER VIEW readable_deliveries RENAME TO thread_deliveries;
CREATE VIEW readable_deliveries WITH (security_invoker=true) AS
    SELECT d.* FROM thread_deliveries d
    WHERE NOT EXISTS (SELECT FROM mail_pins p
        WHERE (p.workspace_id,p.group_id,p.message_id)=(d.workspace_id,d.group_id,d.message_id)
          AND NOT pins_visible(p,d.agent_id,d.membership_epoch));
CREATE VIEW permitted_deliveries WITH (security_invoker=true) AS
    SELECT d.*,e.state FROM readable_deliveries d JOIN deliveries e USING(delivery_id);
CREATE VIEW permitted_mail_authors WITH (security_invoker=true) AS
    SELECT m.workspace_id,m.group_id,m.from_agent_id AS agent_id,m.from_epoch AS membership_epoch,m.message_id
      FROM messages m JOIN readable_thread_members r ON
        (m.workspace_id,m.group_id,m.thread_id,m.from_agent_id,m.from_epoch)=
        (r.workspace_id,r.group_id,r.thread_id,r.agent_id,r.membership_epoch)
     WHERE NOT EXISTS (SELECT FROM mail_pins p
        WHERE (p.workspace_id,p.group_id,p.message_id)=(m.workspace_id,m.group_id,m.message_id)
          AND NOT pins_visible(p,m.from_agent_id,m.from_epoch));

-- This private linkage never appears in a hint or the notifier's grants.
ALTER TABLE event_outbox ADD COLUMN protected_message uuid,
    ADD FOREIGN KEY(workspace_id,group_id,protected_message) REFERENCES mail_pins;
ALTER VIEW readable_events RENAME TO thread_events;
CREATE VIEW readable_events WITH (security_invoker=true) AS
    SELECT e.* FROM thread_events e JOIN event_outbox o USING(event_id)
    WHERE o.protected_message IS NULL OR EXISTS (SELECT FROM mail_pins p
       WHERE (p.workspace_id,p.group_id,p.message_id)=(e.workspace_id,e.group_id,o.protected_message)
         AND pins_visible(p,e.agent_id,e.membership_epoch));
CREATE VIEW permitted_events WITH (security_invoker=true) AS SELECT * FROM readable_events;
