GRANT SELECT,INSERT,UPDATE (used,revoked_at) ON runtime_grants TO ant_proxy;
GRANT SELECT,INSERT,UPDATE (remaining,status,next_due,last_error) ON workflow_triggers TO ant_proxy;
GRANT SELECT,INSERT,UPDATE (revision,status) ON workflow_runs TO ant_proxy;
GRANT SELECT,INSERT,UPDATE (status,response_id,progress,holder,lease_until,lease_epoch,manual,
                            attempts,usage,updated_at) ON workflow_steps TO ant_proxy;
GRANT SELECT,INSERT ON workflow_events,workflow_drafts TO ant_proxy;
