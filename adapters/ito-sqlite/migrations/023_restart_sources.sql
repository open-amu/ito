-- origin is the immediate owner of the files. The immutable selection
-- and checkpoint may come from an earlier execution. A proven absent
-- owner never had a binding and therefore has no selection row at all.
CREATE TEMP TABLE v8_restarts AS SELECT * FROM restarts;
DROP TABLE restarts;
CREATE TABLE restarts (
    execution_id INTEGER PRIMARY KEY REFERENCES executions,
    origin INTEGER NOT NULL UNIQUE REFERENCES executions,
    serial INTEGER NOT NULL CHECK(serial>0),
    manifest_id INTEGER NOT NULL CHECK(manifest_id>0),
    selection_version INTEGER NOT NULL CHECK(selection_version>0),
    checkpoint_execution INTEGER NOT NULL REFERENCES executions,
    FOREIGN KEY(checkpoint_execution,manifest_id,selection_version)
        REFERENCES selections(execution_id,manifest_id,selection_version),
    CHECK(origin!=execution_id AND checkpoint_execution!=execution_id)
) STRICT;
INSERT INTO restarts SELECT *,origin FROM temp.v8_restarts;
DROP TABLE temp.v8_restarts;
CREATE INDEX inherited_checkpoints ON restarts(checkpoint_execution,serial);
CREATE TRIGGER protect_restart_update BEFORE UPDATE ON restarts
BEGIN SELECT RAISE(ABORT,'immutable restart'); END;
CREATE TRIGGER protect_restart_delete BEFORE DELETE ON restarts
BEGIN SELECT RAISE(ABORT,'immutable restart'); END;

-- Keep the chain independently verifiable after the bitmaps are retired.
-- Each indirect edge must exactly repeat its predecessor's source. Neither
-- a refused selection nor an unanswered create is evidence of absence.
CREATE VIEW restart_links AS
SELECT r.execution_id,r.checkpoint_execution AS source,r.serial,r.selection_version
  FROM restarts r JOIN executions x USING(execution_id)
  JOIN executions old ON old.execution_id=r.origin
  JOIN outbox o ON o.execution_id=r.origin AND o.kind='create'
  LEFT JOIN selection_heads h ON h.execution_id=r.origin
 WHERE x.task_id=old.task_id AND old.active=0 AND x.instance_id=old.instance_id
   AND x.generation=old.generation+1 AND x.instance_epoch>old.instance_epoch
   AND ((r.checkpoint_execution=r.origin AND h.pending_version IS NULL
          AND h.confirmed_version=r.selection_version)
     OR (r.checkpoint_execution!=r.origin AND EXISTS (
            SELECT 1 FROM restarts p WHERE p.execution_id=r.origin
             AND p.checkpoint_execution=r.checkpoint_execution AND p.serial=r.serial
             AND p.manifest_id=r.manifest_id AND p.selection_version=r.selection_version)
         AND ((o.result='applied' AND h.selection_version=1
               AND (h.pending_version=1 OR h.confirmed_version=1))
           OR (o.state='ready' AND h.execution_id IS NULL AND EXISTS (
               SELECT 1 FROM evidence e WHERE e.execution_id=r.origin
                 AND e.attempt=o.last_attempt AND e.source='projection' AND e.kind='not_applied')))));

CREATE VIEW restart_sources AS
SELECT l.*,c.issued_epoch FROM restart_links l
  JOIN checkpoints c ON c.execution_id=l.source AND c.serial=l.serial
                    AND c.selection_version=l.selection_version;

CREATE TRIGGER check_restart AFTER INSERT ON restarts
BEGIN
    SELECT RAISE(ABORT,'invalid execution handoff') WHERE NOT EXISTS (
        SELECT 1 FROM restart_sources s JOIN store_meta m ON m.store_epoch=s.issued_epoch
          JOIN executions x USING(execution_id)
         WHERE s.execution_id=NEW.execution_id AND x.active=1
           AND (NEW.origin=NEW.checkpoint_execution OR NOT EXISTS (
                SELECT 1 FROM checkpoints WHERE execution_id=NEW.origin)));
END;

-- Keep every active execution's slots. Until its first publication, keep
-- the exact candidate source as well, including an inherited counter baseline.
CREATE VIEW required_sources AS
SELECT r.execution_id,r.checkpoint_execution AS source,r.serial
  FROM restarts r JOIN executions x USING(execution_id)
 WHERE x.active=1 AND NOT EXISTS (
       SELECT 1 FROM checkpoints c WHERE c.execution_id=r.execution_id);

DELETE FROM checkpoints WHERE execution_id IN (
    SELECT execution_id FROM executions WHERE active=0
    EXCEPT SELECT source FROM required_sources
);
CREATE TRIGGER protect_restart_source BEFORE DELETE ON checkpoints
WHEN EXISTS (SELECT 1 FROM required_sources
              WHERE source=OLD.execution_id AND serial=OLD.serial)
BEGIN SELECT RAISE(ABORT,'checkpoint in use'); END;

-- v8 allowed only paused restarts. Later control requests can change the
-- intent before a proven non-execution is retried, so record each grant.
ALTER TABLE attempts ADD COLUMN restart_intent TEXT
    CHECK(restart_intent IS NULL OR
          (generation>1 AND dispatch_revision IS NOT NULL AND restart_intent IN ('run','paused')));
UPDATE attempts SET restart_intent='paused' WHERE generation>1 AND dispatch_revision IS NOT NULL;
CREATE TRIGGER immutable_restart_intent BEFORE UPDATE OF restart_intent ON attempts
BEGIN SELECT RAISE(ABORT,'immutable restart intent'); END;

DROP TRIGGER guard_create_attempt;
CREATE TRIGGER guard_create_attempt BEFORE INSERT ON attempts
WHEN (SELECT kind FROM outbox WHERE effect_id=NEW.effect_id)='create'
BEGIN
    SELECT RAISE(ABORT,'invalid create attempt')
    WHERE NOT EXISTS (
        SELECT 1 FROM outbox o
        JOIN executions x USING(execution_id)
        JOIN tasks t USING(task_id)
        JOIN claims c USING(execution_id,task_id,output_id)
        LEFT JOIN attempts a ON a.execution_id=x.execution_id AND a.attempt=o.last_attempt
        WHERE o.effect_id=NEW.effect_id AND x.active=1 AND o.state='ready'
          AND NEW.ordinal=coalesce(a.ordinal,0)+1
          AND NOT EXISTS (SELECT 1 FROM quarantines WHERE execution_id=x.execution_id)
          AND ((x.generation=1 AND t.desired='run')
            OR (x.generation>1 AND NEW.restart_intent=t.desired
                AND NEW.attempt=coalesce(o.last_attempt,0)+1
                AND (o.last_attempt IS NULL OR EXISTS (
                    SELECT 1 FROM evidence e WHERE e.execution_id=x.execution_id
                    AND e.attempt=o.last_attempt AND e.source='projection' AND e.kind='not_applied'
                )) AND EXISTS (
                    SELECT 1 FROM restart_sources s JOIN store_meta m ON m.store_epoch=s.issued_epoch
                     WHERE s.execution_id=x.execution_id
                )))
    ) OR NEW.attempt<=coalesce((
        SELECT max(attempt) FROM attempts WHERE execution_id=NEW.execution_id
    ),0);
END;
