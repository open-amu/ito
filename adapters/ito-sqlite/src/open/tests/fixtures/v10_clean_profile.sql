-- A v10 store after clean shutdown has a durable local watermark but
-- has never authorized a network capability.
UPDATE shutdown_marker SET clean=1, high_water=(SELECT high_water FROM event_cursor);
PRAGMA user_version=10;
