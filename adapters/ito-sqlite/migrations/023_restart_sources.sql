-- Ownership always moves one generation at a time. When the previous
-- writer died during recheck it had no checkpoint of its own. Only then
-- may this immutable edge name a more distant source for the same serial.
ALTER TABLE restarts ADD COLUMN checkpoint_execution INTEGER REFERENCES executions
    CHECK(checkpoint_execution!=origin AND checkpoint_execution!=execution_id);

CREATE VIEW restart_sources AS
SELECT r.execution_id,c.execution_id AS source,c.serial,c.selection_version,c.issued_epoch
  FROM restarts r
  JOIN checkpoints c ON c.execution_id=coalesce(r.checkpoint_execution,r.origin)
                    AND c.serial=r.serial
 WHERE (r.checkpoint_execution IS NULL AND c.selection_version=r.selection_version)
    OR (r.checkpoint_execution IS NOT NULL AND r.selection_version=1
        AND NOT EXISTS (SELECT 1 FROM checkpoints WHERE execution_id=r.origin)
        AND EXISTS (SELECT 1 FROM restarts p
                     WHERE p.execution_id=r.origin AND p.serial=r.serial
                       AND coalesce(p.checkpoint_execution,p.origin)=r.checkpoint_execution));

CREATE TRIGGER check_restart_source AFTER INSERT ON restarts
BEGIN
    SELECT RAISE(ABORT,'unverified restart source') WHERE NOT EXISTS (
        SELECT 1 FROM restart_sources s JOIN store_meta m ON m.store_epoch=s.issued_epoch
         WHERE s.execution_id=NEW.execution_id);
END;

-- A source is retained even across repeated crashes and cannot be
-- pruned as if it still belonged to a running writer.
CREATE INDEX inherited_checkpoints ON restarts(checkpoint_execution,serial)
    WHERE checkpoint_execution IS NOT NULL;
CREATE TRIGGER protect_restart_source BEFORE DELETE ON checkpoints
WHEN EXISTS (SELECT 1 FROM restarts WHERE serial=OLD.serial AND
             ((origin=OLD.execution_id AND checkpoint_execution IS NULL)
              OR checkpoint_execution=OLD.execution_id))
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
