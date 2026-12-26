GRANT SELECT, INSERT, UPDATE (head_version,revoked_at) ON contexts TO ant_proxy;
GRANT SELECT, INSERT ON context_versions TO ant_proxy;
GRANT SELECT, INSERT, UPDATE (closed_at) ON context_requests TO ant_proxy;
GRANT SELECT, INSERT, UPDATE (revoked_at) ON context_grants TO ant_proxy;
GRANT SELECT ON context_participants, context_scopes, context_projections, readable_contexts TO ant_proxy;
