-- A null mark excludes all executions until a managed owner starts
-- new coverage. Upgrades cannot inherit the old sidecar's lower bound.
CREATE TABLE process_lock (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1) REFERENCES store_meta(singleton),
    mark BLOB CHECK (mark IS NULL OR (length(mark) = 16 AND mark != zeroblob(16)))
) STRICT;
INSERT INTO process_lock(singleton) SELECT singleton FROM store_meta;

CREATE TRIGGER retain_process_lock BEFORE DELETE ON process_lock
BEGIN
    SELECT RAISE(ABORT, 'missing process lock');
END;
