-- An in-row checkpoint is bounded to a 128 KiB bitmap plus fixed metadata.
-- SQLite publishes it with the task revision. The next commit retains the
-- previous intact row, even if the newest row has lost its checksum.
CREATE TABLE checkpoints (
    execution_id INTEGER NOT NULL,
    serial INTEGER NOT NULL CHECK(serial>0),
    issued_epoch INTEGER NOT NULL REFERENCES store_epochs,
    binding_id INTEGER NOT NULL,
    selection_version INTEGER NOT NULL,
    format_version INTEGER NOT NULL CHECK(format_version=1),
    driver TEXT NOT NULL CHECK(length(CAST(driver AS BLOB)) BETWEEN 1 AND 64),
    context BLOB NOT NULL CHECK(length(context)=32),
    piece_count INTEGER NOT NULL CHECK(piece_count BETWEEN 1 AND 1048576),
    verified BLOB NOT NULL CHECK(length(verified)=(piece_count+7)/8),
    needs_recheck INTEGER NOT NULL CHECK(needs_recheck IN (0,1)),
    counters BLOB NOT NULL CHECK(length(counters)=49),
    digest BLOB NOT NULL CHECK(length(digest)=32),
    PRIMARY KEY(execution_id,serial),
    FOREIGN KEY(execution_id,binding_id) REFERENCES bindings(execution_id,binding_id),
    FOREIGN KEY(execution_id,selection_version) REFERENCES selections(execution_id,selection_version)
) STRICT;

CREATE TRIGGER check_checkpoint BEFORE INSERT ON checkpoints
BEGIN
    SELECT RAISE(ABORT,'checkpoint out of order')
      WHERE NEW.serial!=1+coalesce((SELECT max(serial) FROM checkpoints
              WHERE execution_id=NEW.execution_id),0);
    SELECT RAISE(ABORT,'unconfirmed checkpoint') WHERE NOT EXISTS (
        SELECT 1 FROM content_layouts l JOIN selection_heads h USING(execution_id)
          JOIN store_meta m ON m.singleton=1
        WHERE l.execution_id=NEW.execution_id AND l.binding_id=NEW.binding_id
          AND h.pending_version IS NULL AND h.confirmed_version=NEW.selection_version
          AND m.store_epoch=NEW.issued_epoch);
END;

CREATE TRIGGER protect_checkpoint_identity BEFORE UPDATE OF
    execution_id,serial,issued_epoch,binding_id,selection_version ON checkpoints
BEGIN SELECT RAISE(ABORT,'immutable checkpoint identity'); END;

-- A pinned restart may create a metadata-only
-- session under pause intent. Ordinary delivery still requires Run.
DROP TRIGGER guard_create_attempt;
CREATE TRIGGER guard_create_attempt BEFORE INSERT ON attempts
WHEN (SELECT kind FROM outbox WHERE effect_id = NEW.effect_id) = 'create'
BEGIN
    SELECT RAISE(ABORT, 'invalid create attempt')
    WHERE NOT EXISTS (
        SELECT 1 FROM outbox o
        JOIN executions x USING (execution_id)
        JOIN tasks t USING (task_id)
        JOIN claims c USING (execution_id, task_id, output_id)
        LEFT JOIN attempts a ON a.execution_id=x.execution_id AND a.attempt=o.last_attempt
        WHERE o.effect_id = NEW.effect_id AND x.active = 1
          AND o.state = 'ready' AND (t.desired = 'run' OR (
              t.desired='paused' AND NEW.attempt=coalesce(o.last_attempt,0)+1
              AND (o.last_attempt IS NULL OR EXISTS (
                  SELECT 1 FROM evidence e WHERE e.execution_id=x.execution_id
                  AND e.attempt=o.last_attempt AND e.source='projection' AND e.kind='not_applied'
              )) AND EXISTS(
                  SELECT 1 FROM restarts r JOIN checkpoints k ON k.execution_id=r.origin
                    AND k.serial=r.serial AND k.selection_version=r.selection_version
                  JOIN store_meta m ON m.store_epoch=k.issued_epoch
                  WHERE r.execution_id=x.execution_id
              )
          ))
          AND NEW.ordinal = COALESCE(a.ordinal, 0) + 1
          AND NOT EXISTS (SELECT 1 FROM quarantines WHERE execution_id = x.execution_id)
    ) OR NEW.attempt <= COALESCE((
        SELECT max(attempt) FROM attempts WHERE execution_id = NEW.execution_id
    ), 0);
END;
