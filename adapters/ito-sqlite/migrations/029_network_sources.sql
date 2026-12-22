-- Only an initial managed create may attach sources. Insert the bounded
-- ciphertext rows, seal their order, then insert the first file manifest.
-- Both deferred references must resolve in the same acceptance transaction.
-- The first execution is evidence of admission, never a read restriction
-- after a handoff. The archive belongs to the task for its entire lifetime.
CREATE TABLE network_source_sets (
    task_id INTEGER PRIMARY KEY REFERENCES tasks,
    profile_id INTEGER NOT NULL CHECK (profile_id>0),
    source_id INTEGER NOT NULL CHECK (source_id>0),
    initial_execution INTEGER NOT NULL REFERENCES file_manifests(execution_id)
        DEFERRABLE INITIALLY DEFERRED,
    entry_count INTEGER NOT NULL CHECK (entry_count BETWEEN 1 AND 128),
    tag BLOB NOT NULL CHECK (length(tag)=32),
    FOREIGN KEY (initial_execution,task_id) REFERENCES executions(execution_id,task_id)
) STRICT;

CREATE TABLE network_sources (
    task_id INTEGER NOT NULL REFERENCES network_source_sets DEFERRABLE INITIALLY DEFERRED,
    ordinal INTEGER NOT NULL CHECK (ordinal BETWEEN 1 AND 128),
    kind TEXT NOT NULL CHECK (kind IN ('tracker','web_seed','http_seed','explicit_peer')),
    tier INTEGER NOT NULL CHECK (tier BETWEEN 0 AND 127 AND (tier=0 OR kind='tracker')),
    ciphertext BLOB NOT NULL CHECK (length(ciphertext) BETWEEN 1 AND 4352),
    PRIMARY KEY (task_id,ordinal)
) STRICT, WITHOUT ROWID;

-- A BEFORE INSERT guard is needed even on immutable tables. INSERT OR
-- REPLACE can bypass delete triggers when recursive triggers are off.
CREATE TRIGGER guard_network_source_set BEFORE INSERT ON network_source_sets
BEGIN
    SELECT RAISE(ABORT,'invalid source admission') WHERE
        EXISTS (SELECT 1 FROM network_source_sets WHERE task_id=NEW.task_id)
        OR EXISTS (SELECT 1 FROM file_manifests WHERE execution_id=NEW.initial_execution)
        OR NOT EXISTS (
            SELECT 1 FROM tasks t JOIN executions e USING(task_id) JOIN store_meta m ON m.singleton=1
            WHERE t.task_id=NEW.task_id AND t.source_id=NEW.source_id AND t.revision=1
              AND m.profile_id=NEW.profile_id AND e.execution_id=NEW.initial_execution
              AND e.generation=1 AND e.active=1);
    SELECT RAISE(ABORT,'incomplete source set') WHERE
        (SELECT count(*) FROM network_sources WHERE task_id=NEW.task_id)<>NEW.entry_count
        OR (SELECT max(ordinal) FROM network_sources WHERE task_id=NEW.task_id)<>NEW.entry_count;
END;
CREATE TRIGGER guard_network_source BEFORE INSERT ON network_sources
WHEN EXISTS (SELECT 1 FROM network_source_sets WHERE task_id=NEW.task_id)
BEGIN SELECT RAISE(ABORT,'sealed source set'); END;

CREATE TRIGGER protect_network_source_set_update BEFORE UPDATE ON network_source_sets
BEGIN SELECT RAISE(ABORT,'immutable source set'); END;
CREATE TRIGGER protect_network_source_set_delete BEFORE DELETE ON network_source_sets
BEGIN SELECT RAISE(ABORT,'immutable source set'); END;
CREATE TRIGGER protect_network_source_update BEFORE UPDATE ON network_sources
BEGIN SELECT RAISE(ABORT,'immutable source'); END;
CREATE TRIGGER protect_network_source_delete BEFORE DELETE ON network_sources
BEGIN SELECT RAISE(ABORT,'immutable source'); END;

-- Replay, scoped reads and cold validation check the same durable ownership.
-- No key, decryption, live binding or current output claim is required.
CREATE VIEW network_source_inventory AS
SELECT s.*,
       EXISTS (
           SELECT 1 FROM tasks t JOIN executions e USING(task_id)
           JOIN file_manifests f USING(execution_id) JOIN store_meta m ON m.singleton=1
           WHERE t.task_id=s.task_id AND t.source_id=s.source_id AND m.profile_id=s.profile_id
             AND e.execution_id=s.initial_execution AND e.generation=1
       ) AND (SELECT count(*) FROM network_sources WHERE task_id=s.task_id)=s.entry_count
         AND (SELECT max(ordinal) FROM network_sources WHERE task_id=s.task_id)=s.entry_count
         AS complete
FROM network_source_sets s;
