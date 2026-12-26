-- A legacy proxy cannot enforce a revision, handoff or sealed ballot.
DO $$
BEGIN
    IF EXISTS (SELECT FROM tasks) THEN
        RAISE EXCEPTION 'Cannot downgrade a task ledger in use';
    END IF;
END $$;
DROP TABLE task_critiques;
DROP VIEW revealed_task_opinions;
DROP VIEW task_consultation_phase;
DROP TABLE task_opinions;
DROP TABLE task_consultations;
ALTER TABLE items DROP CONSTRAINT item_handoff, DROP CONSTRAINT item_result;
DROP TABLE task_reassignments;
DROP TABLE task_result_reviews;
DROP TABLE task_results;
DROP VIEW task_plan_documents;
DROP VIEW task_cards;
DROP VIEW task_work_for_reader;
DROP VIEW task_work;
DROP TABLE task_dependencies;
DROP INDEX task_assignments;
ALTER TABLE items
    DROP CONSTRAINT finished_result, DROP CONSTRAINT pending_suspended, DROP CONSTRAINT item_plan,
    DROP COLUMN accepted, DROP COLUMN result_id, DROP COLUMN pending_id,
    DROP COLUMN plan_hold, DROP COLUMN pause_reason, DROP COLUMN candidates,
    DROP COLUMN brief, DROP COLUMN topic_id;
DROP TABLE agreements;
ALTER TABLE task_topics DROP CONSTRAINT current_revision;
DROP TABLE plan_revisions;
DROP TABLE task_objections;
DROP TABLE task_rounds;
DROP TABLE task_topics;
DROP VIEW readable_task_packets;
DROP FUNCTION task_pins_visible(task_packets);
DROP TABLE task_packets;
DROP TABLE task_acknowledgments;
DROP TABLE task_handshakes;
DROP VIEW task_parties;
DROP INDEX task_discovery;
ALTER TABLE task_agents DROP COLUMN task_grant_id;
DROP TABLE tasks;
