-- A legacy reader would ignore task grants and misinterpret group threads.
-- Only a disposable, empty or direct-only lab can be returned to 0003.
DO $$
BEGIN
    IF EXISTS (SELECT FROM threads WHERE scope <> 'agent' OR task_id IS NOT NULL) THEN
        RAISE EXCEPTION 'Cannot downgrade a mailbox with group or task conversations';
    END IF;
END $$;
DROP VIEW readable_events;
DROP VIEW readable_deliveries;
DROP VIEW readable_thread_members;
ALTER TABLE event_outbox DROP COLUMN thread_id;
ALTER TABLE deliveries DROP COLUMN thread_id;
DROP INDEX deliveries_by_message;
ALTER TABLE messages DROP CONSTRAINT mail_author, DROP COLUMN to_agent_id;
DROP TABLE thread_members;
DROP TABLE threads;
ALTER TABLE task_agents DROP COLUMN mail_grant_id;
