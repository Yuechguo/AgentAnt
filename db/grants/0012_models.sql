-- No fixture opt-in here: even the default synthetic proxy is model-free.
-- Only test_models provisions ordinary sessions and its temporary mock route.
GRANT SELECT, UPDATE (version,origin_hash,allow_trace,allow_context,capture)
    ON model_sessions TO ant_proxy;
GRANT SELECT, INSERT, DELETE ON model_fences, model_traces TO ant_proxy;
ALTER TABLE model_fences ENABLE ROW LEVEL SECURITY;
CREATE POLICY read_fence ON model_fences FOR SELECT TO ant_proxy USING (true);
CREATE POLICY add_fence ON model_fences FOR INSERT TO ant_proxy WITH CHECK (expires_at>clock_timestamp());
CREATE POLICY expire_fence ON model_fences FOR DELETE TO ant_proxy USING (expires_at<=clock_timestamp());
GRANT SELECT, INSERT, UPDATE (tokens,uncertain,requests,minute_no) ON model_meter TO ant_proxy;
GRANT SELECT ON model_trace_metadata TO ant_proxy;

-- Row-lock privilege for live policy checks; the application cannot issue
-- model-use or source approvals, change ceilings or lengthen retention.
GRANT SELECT, UPDATE (capture_max) ON model_routes, model_publications TO ant_proxy;
ALTER TABLE model_routes ENABLE ROW LEVEL SECURITY;
ALTER TABLE model_publications ENABLE ROW LEVEL SECURITY;
CREATE POLICY lock_only ON model_routes TO ant_proxy USING (true) WITH CHECK (false);
CREATE POLICY lock_only ON model_publications TO ant_proxy USING (true) WITH CHECK (false);
