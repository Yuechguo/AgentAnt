GRANT UPDATE (state,received_at,read_at,closed_at) ON deliveries TO ant_proxy;
GRANT SELECT,INSERT,UPDATE (position) ON device_offsets TO ant_proxy;
GRANT SELECT,INSERT,DELETE ON inbox_pages TO ant_proxy;
GRANT SELECT,INSERT,UPDATE (holder_session,lease_epoch,expires_at,outcome,response_id)
    ON mail_processing TO ant_proxy;
GRANT SELECT,INSERT ON mail_attempts TO ant_proxy;

-- No runtime approved in the default fixture. The proxy may lock or stop
-- a provisioned policy; it cannot install, enlarge, or reactivate one.
GRANT SELECT,UPDATE (stopped_at) ON mail_automation TO ant_proxy;
ALTER TABLE mail_automation ENABLE ROW LEVEL SECURITY;
CREATE POLICY read_automation ON mail_automation FOR SELECT TO ant_proxy USING (true);
CREATE POLICY stop_automation ON mail_automation FOR UPDATE TO ant_proxy
    USING (true) WITH CHECK (stopped_at IS NOT NULL);
