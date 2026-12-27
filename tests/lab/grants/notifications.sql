-- No SELECT on group_agents, readable events, or the outbox's scope columns.
GRANT SELECT (event_id, route) ON pending_wakeups TO ant_worker;
