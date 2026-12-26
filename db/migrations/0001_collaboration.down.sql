-- Initial-schema reversal is destructive; the migration test runs on an empty lab database.
DROP TABLE event_outbox;
DROP TABLE audit_events;
DROP TABLE deliveries;
DROP TABLE inbox_heads;
DROP TABLE messages;
DROP TABLE command_receipts;
DROP TABLE items;
DROP TABLE task_agents;
DROP TABLE sessions;
DROP TABLE group_agents;
