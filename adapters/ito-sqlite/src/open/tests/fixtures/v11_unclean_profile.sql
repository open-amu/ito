-- The last host started after a clean shutdown at event 14. Its completed
-- writer has neither a stop receipt nor a handoff to another generation.
UPDATE shutdown_marker SET clean=0 WHERE singleton=1;
PRAGMA user_version=11;
