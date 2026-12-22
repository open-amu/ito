-- A writer may supply one additional verified layout before the user selects
-- files. The task owns this batch across handoffs. Neither batch can replace
-- the other, and an info-only exchange never requires a row here.
CREATE TABLE metadata_source_sets (
    task_id INTEGER PRIMARY KEY REFERENCES tasks,
    profile_id INTEGER NOT NULL CHECK (profile_id>0),
    source_id INTEGER NOT NULL CHECK (source_id>0),
    execution_id INTEGER NOT NULL REFERENCES file_manifests,
    binding_id INTEGER NOT NULL,
    manifest_id INTEGER NOT NULL CHECK (manifest_id>0),
    layout BLOB NOT NULL CHECK (length(layout) BETWEEN 24 AND 131080 AND length(layout)%16=8),
    entry_count INTEGER NOT NULL CHECK (entry_count BETWEEN 1 AND 128),
    tag BLOB NOT NULL CHECK (length(tag)=32),
    FOREIGN KEY (execution_id,task_id) REFERENCES executions(execution_id,task_id),
    FOREIGN KEY (execution_id,binding_id) REFERENCES bindings(execution_id,binding_id)
) STRICT;

CREATE TABLE metadata_sources (
    task_id INTEGER NOT NULL REFERENCES metadata_source_sets DEFERRABLE INITIALLY DEFERRED,
    ordinal INTEGER NOT NULL CHECK (ordinal BETWEEN 1 AND 128),
    kind TEXT NOT NULL CHECK (kind IN ('tracker','web_seed','http_seed')),
    tier INTEGER NOT NULL CHECK (tier BETWEEN 0 AND 127 AND (tier=0 OR kind='tracker')),
    ciphertext BLOB CHECK (length(ciphertext) BETWEEN 1 AND 4352),
    PRIMARY KEY (task_id,ordinal)
) STRICT, WITHOUT ROWID;

CREATE TRIGGER guard_metadata_source_set BEFORE INSERT ON metadata_source_sets
BEGIN
    SELECT RAISE(ABORT,'invalid metadata admission') WHERE
        EXISTS (SELECT 1 FROM metadata_source_sets WHERE task_id=NEW.task_id)
        OR EXISTS (SELECT 1 FROM network_source_sets WHERE task_id=NEW.task_id AND tag=NEW.tag)
        OR NOT EXISTS (
            SELECT 1 FROM tasks t JOIN executions x USING(task_id)
            JOIN claims c USING(execution_id,task_id) JOIN bindings b USING(execution_id)
            JOIN outbox o USING(execution_id,binding_id)
            JOIN store_meta m ON m.singleton=1 JOIN recovery_barrier r USING(store_epoch)
            WHERE t.task_id=NEW.task_id AND t.source_id=NEW.source_id AND m.profile_id=NEW.profile_id
              AND t.released=0 AND t.desired!='removed' AND t.frozen_after_restore=0
              AND x.execution_id=NEW.execution_id AND x.active=1 AND r.verified=1
              AND b.binding_id=NEW.binding_id AND b.active=1 AND o.kind='create'
              AND o.state='confirmed' AND o.result='applied' AND o.last_attempt=b.attempt
              AND NOT EXISTS (SELECT 1 FROM quarantines q WHERE q.execution_id=x.execution_id));
    SELECT RAISE(ABORT,'metadata layout mismatch') WHERE EXISTS (
        SELECT 1 FROM content_layouts l JOIN executions x USING(execution_id)
        WHERE x.task_id=NEW.task_id AND (l.manifest_id!=NEW.manifest_id OR l.layout!=NEW.layout));
    SELECT RAISE(ABORT,'incomplete metadata sources') WHERE
        (SELECT count(*) FROM metadata_sources WHERE task_id=NEW.task_id)<>NEW.entry_count
        OR (SELECT max(ordinal) FROM metadata_sources WHERE task_id=NEW.task_id)<>NEW.entry_count;
END;

-- Either submission may win the race to pin the first layout.
CREATE TRIGGER guard_metadata_layout BEFORE INSERT ON content_layouts
WHEN EXISTS (
    SELECT 1 FROM metadata_source_sets s JOIN executions x USING(task_id)
    WHERE x.execution_id=NEW.execution_id AND (NEW.manifest_id!=s.manifest_id OR NEW.layout!=s.layout))
BEGIN SELECT RAISE(ABORT,'supplement layout mismatch'); END;

CREATE TRIGGER guard_metadata_source BEFORE INSERT ON metadata_sources
WHEN NEW.ciphertext IS NULL
  OR EXISTS (SELECT 1 FROM metadata_source_sets WHERE task_id=NEW.task_id)
BEGIN SELECT RAISE(ABORT,'sealed metadata sources'); END;
CREATE TRIGGER protect_metadata_source_set_update BEFORE UPDATE ON metadata_source_sets
BEGIN SELECT RAISE(ABORT,'immutable metadata set'); END;
CREATE TRIGGER protect_metadata_source_set_delete BEFORE DELETE ON metadata_source_sets
BEGIN SELECT RAISE(ABORT,'immutable metadata set'); END;
CREATE TRIGGER protect_metadata_source_update BEFORE UPDATE ON metadata_sources
WHEN OLD.ciphertext IS NULL OR NEW.ciphertext IS NOT NULL
  OR NEW.task_id<>OLD.task_id OR NEW.ordinal<>OLD.ordinal
  OR NEW.kind<>OLD.kind OR NEW.tier<>OLD.tier
  OR NOT EXISTS (SELECT 1 FROM tasks WHERE task_id=OLD.task_id AND released=1)
BEGIN SELECT RAISE(ABORT,'immutable metadata source'); END;
CREATE TRIGGER protect_metadata_source_delete BEFORE DELETE ON metadata_sources
BEGIN SELECT RAISE(ABORT,'immutable metadata source'); END;

CREATE VIEW metadata_source_inventory AS
SELECT s.*, (SELECT released FROM tasks WHERE task_id=s.task_id) AS retired,
       EXISTS (
           SELECT 1 FROM tasks t JOIN executions x USING(task_id)
           JOIN file_manifests f USING(execution_id) JOIN bindings b USING(execution_id)
           JOIN store_meta m ON m.singleton=1
           WHERE t.task_id=s.task_id AND t.source_id=s.source_id AND m.profile_id=s.profile_id
             AND x.execution_id=s.execution_id AND b.binding_id=s.binding_id
       ) AND NOT EXISTS (
           SELECT 1 FROM content_layouts l JOIN executions x USING(execution_id)
           WHERE x.task_id=s.task_id AND (l.manifest_id!=s.manifest_id OR l.layout!=s.layout)
       ) AND NOT EXISTS (
           SELECT 1 FROM network_source_sets a WHERE a.task_id=s.task_id AND a.tag=s.tag
       ) AND (SELECT count(*) FROM metadata_sources WHERE task_id=s.task_id)=s.entry_count
         AND (SELECT max(ordinal) FROM metadata_sources WHERE task_id=s.task_id)=s.entry_count
         AND NOT EXISTS (
             SELECT 1 FROM metadata_sources n JOIN tasks t USING(task_id)
             WHERE n.task_id=s.task_id AND (n.ciphertext IS NULL)<>t.released
         ) AS complete
FROM metadata_source_sets s;
