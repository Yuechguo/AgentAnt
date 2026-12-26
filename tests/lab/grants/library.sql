-- No access for workers, collectors or anonymous roles.
GRANT SELECT, INSERT, UPDATE (body,version) ON library_memories TO ant_proxy;
GRANT SELECT, INSERT, UPDATE (latest) ON library_assets TO ant_proxy;
GRANT SELECT, INSERT, UPDATE (state,reviewed_at,recommended,document) ON library_versions TO ant_proxy;
GRANT SELECT, INSERT ON library_readers, library_evidence TO ant_proxy;
GRANT SELECT, INSERT, DELETE ON library_bindings, library_task_locks TO ant_proxy;
GRANT SELECT ON library_live, library_published, readable_library, library_bindable, library_locked TO ant_proxy;
