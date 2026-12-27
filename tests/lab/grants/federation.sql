-- FOR SHARE requires a column UPDATE grant. The lock_subject RLS policy's
-- false WITH CHECK prevents a proxy from modifying (or restoring) a mapping.
GRANT SELECT, UPDATE (revoked_at) ON federated_subjects TO ant_proxy;
