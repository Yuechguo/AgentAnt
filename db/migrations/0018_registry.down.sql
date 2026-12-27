-- Even a withdrawn service owns grant tombstones and quota history. Dropping
-- them would allow the same names to be republished without that history.
DO $$ BEGIN
    IF EXISTS (SELECT FROM registry_services) THEN
        RAISE EXCEPTION 'Reconcile and archive registered services before downgrade';
    END IF;
END $$;
DROP VIEW live_registry;
DROP TABLE registry_quota, registry_access, registry_services;
