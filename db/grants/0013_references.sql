GRANT SELECT ON visible_assets,thread_events,thread_deliveries,permitted_events,
    permitted_deliveries,permitted_mail_authors TO ant_proxy;
GRANT INSERT, SELECT ON mail_pins TO ant_proxy;
