-- Task discussion is a separate permission from claiming work or reading
-- status. Only a new, explicit grant can enable it. A replacement UUID does
-- not restore the threads of a previous grant, even within one group epoch.
ALTER TABLE task_agents ADD COLUMN mail_grant_id uuid;

CREATE TABLE threads (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    thread_id uuid NOT NULL,
    scope text NOT NULL CHECK (scope IN ('agent','group','task')),
    task_id text,
    member_count integer NOT NULL CHECK (member_count >= 2),
    PRIMARY KEY (workspace_id, group_id, thread_id),
    FOREIGN KEY (workspace_id, group_id) REFERENCES collaboration_groups,
    CHECK (scope <> 'agent' OR member_count = 2),
    CHECK (scope <> 'group' OR task_id IS NULL),
    CHECK (scope <> 'task' OR task_id IS NOT NULL)
);

-- The author is also a participant. The unique name within a thread prevents
-- a second epoch of the same agent from joining an old conversation.
CREATE TABLE thread_members (
    workspace_id text NOT NULL,
    group_id text NOT NULL,
    thread_id uuid NOT NULL,
    agent_id text NOT NULL,
    membership_epoch bigint NOT NULL,
    mail_grant_id uuid,
    PRIMARY KEY (workspace_id, group_id, thread_id, agent_id, membership_epoch),
    UNIQUE (workspace_id, group_id, thread_id, agent_id),
    FOREIGN KEY (workspace_id, group_id, thread_id) REFERENCES threads,
    FOREIGN KEY (workspace_id, group_id, agent_id, membership_epoch) REFERENCES group_agents
);

-- A private reply inside a wider thread is still a private message.
ALTER TABLE messages ADD COLUMN to_agent_id text;
ALTER TABLE deliveries ADD COLUMN thread_id uuid;
CREATE INDEX deliveries_by_message ON deliveries (workspace_id, group_id, message_id);

-- Pre-D03 messages are strictly two-party. Use the actual old deliveries,
-- including inactive bindings, never today's membership or display names.
DO $$
BEGIN
    IF EXISTS (
        SELECT FROM messages m LEFT JOIN deliveries d USING (workspace_id,group_id,message_id)
        GROUP BY workspace_id,group_id,message_id HAVING count(d.delivery_id) <> 1
    ) THEN
        RAISE EXCEPTION 'Cannot establish the original private message audience';
    END IF;
END $$;
INSERT INTO threads (workspace_id,group_id,thread_id,scope,member_count)
    SELECT DISTINCT workspace_id,group_id,thread_id,'agent',2 FROM messages;
UPDATE deliveries d SET thread_id=m.thread_id FROM messages m
    WHERE (m.workspace_id,m.group_id,m.message_id)=(d.workspace_id,d.group_id,d.message_id);
UPDATE messages m SET to_agent_id=d.agent_id FROM deliveries d
    WHERE (m.workspace_id,m.group_id,m.message_id)=(d.workspace_id,d.group_id,d.message_id);
INSERT INTO thread_members (workspace_id,group_id,thread_id,agent_id,membership_epoch)
    SELECT workspace_id,group_id,thread_id,from_agent_id,from_epoch FROM messages
    UNION
    SELECT workspace_id,group_id,thread_id,agent_id,membership_epoch FROM deliveries;
DO $$
BEGIN
    IF EXISTS (
        SELECT FROM thread_members GROUP BY workspace_id,group_id,thread_id HAVING count(*) <> 2
    ) THEN
        RAISE EXCEPTION 'Cannot establish the original private thread participants';
    END IF;
END $$;

ALTER TABLE messages
    ADD CONSTRAINT mail_no_self CHECK (to_agent_id <> from_agent_id),
    ADD CONSTRAINT mail_author FOREIGN KEY (workspace_id,group_id,thread_id,from_agent_id,from_epoch)
        REFERENCES thread_members,
    ADD CONSTRAINT mail_target FOREIGN KEY (workspace_id,group_id,thread_id,to_agent_id)
        REFERENCES thread_members (workspace_id,group_id,thread_id,agent_id);
ALTER TABLE deliveries
    ALTER COLUMN thread_id SET NOT NULL,
    ADD CONSTRAINT mail_recipient FOREIGN KEY (workspace_id,group_id,thread_id,agent_id,membership_epoch)
        REFERENCES thread_members,
    ADD CONSTRAINT mail_thread FOREIGN KEY (workspace_id,group_id,thread_id,message_id)
        REFERENCES messages (workspace_id,group_id,thread_id,message_id);
-- Legacy hints and non-mail events have no thread. Nothing from this
-- internal authorization link is added to the SSE frame or worker grants.
ALTER TABLE event_outbox
    ADD COLUMN thread_id uuid,
    ADD CONSTRAINT mail_event_recipient FOREIGN KEY (workspace_id,group_id,thread_id,agent_id,membership_epoch)
        REFERENCES thread_members;

-- All readers still have to authenticate their own binding and epoch.
-- Check the task grant on both pagination and cursor lookup, before LIMIT.
CREATE VIEW readable_thread_members WITH (security_invoker=true) AS
    SELECT m.workspace_id,m.group_id,m.thread_id,m.agent_id,m.membership_epoch,t.task_id
      FROM thread_members m JOIN threads t USING (workspace_id,group_id,thread_id)
     WHERE t.task_id IS NULL OR EXISTS (
        SELECT FROM task_agents a
         WHERE (a.workspace_id,a.group_id,a.task_id,a.agent_id,a.membership_epoch)
             = (m.workspace_id,m.group_id,t.task_id,m.agent_id,m.membership_epoch)
           AND a.mail_grant_id=m.mail_grant_id
     );
CREATE VIEW readable_deliveries WITH (security_invoker=true) AS
    SELECT d.*,r.task_id FROM deliveries d
      JOIN readable_thread_members r USING (workspace_id,group_id,thread_id,agent_id,membership_epoch);
CREATE VIEW readable_events WITH (security_invoker=true) AS
    SELECT e.* FROM event_outbox e WHERE e.thread_id IS NULL OR EXISTS (
        SELECT FROM readable_thread_members r
         WHERE (r.workspace_id,r.group_id,r.thread_id,r.agent_id,r.membership_epoch)
             = (e.workspace_id,e.group_id,e.thread_id,e.agent_id,e.membership_epoch)
    );
