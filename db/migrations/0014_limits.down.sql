-- Drain guarded proxies before reverting. This discards quota configuration
-- and ephemeral credits only; accepted operations belong to the application.
DROP FUNCTION admit_request(bytea, text, uuid);
DROP INDEX request_slots_scope;
DROP TABLE request_slots;
DROP TABLE request_agent_buckets;
DROP TABLE request_group_buckets;
DROP TABLE request_agent_limits;
DROP TABLE request_limits;
