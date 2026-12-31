-- An unsent execution can lose inherited coverage only once. Keep the
-- observation independently of its event, its old bitmap and future writers.
CREATE TABLE completion_invalidations (
    execution_id INTEGER PRIMARY KEY REFERENCES retirements(execution_id),
    revision INTEGER NOT NULL CHECK(revision>1),
    event_seq INTEGER NOT NULL UNIQUE CHECK(event_seq>0),
    piece_index INTEGER NOT NULL CHECK(piece_index BETWEEN 0 AND 1048575)
) STRICT;

-- Projection has advanced the revision but has not cleared coverage yet.
-- The transaction must next clear all three fields and publish that change.
CREATE TRIGGER guard_completion_invalidation BEFORE INSERT ON completion_invalidations
WHEN NOT EXISTS (
    SELECT 1 FROM retirements r JOIN executions x USING(execution_id)
    JOIN tasks t USING(task_id) JOIN claims c USING(execution_id,task_id,output_id)
    JOIN checkpoints k ON k.execution_id=r.meter_execution AND k.serial=r.meter_serial
    JOIN outbox o ON o.execution_id=x.execution_id AND o.kind='create'
    JOIN task_metainfo m ON m.task_id=t.task_id
    JOIN event_cursor w ON w.singleton=1
    JOIN store_meta h ON h.singleton=1
    JOIN recovery_barrier b ON b.store_epoch=h.store_epoch AND b.verified=1
    WHERE r.execution_id=NEW.execution_id AND x.active=1 AND t.desired!='removed'
      AND t.released=0 AND t.frozen_after_restore=0 AND o.state='ready' AND o.last_attempt IS NULL
      AND t.completion IN ('wanted_only','all_verified') AND t.checkpoint_serial IS NULL
      AND r.selection_execution IS NOT NULL AND m.envelope IS NOT NULL
      AND t.revision=NEW.revision AND r.revision<NEW.revision
      AND t.updated_seq=NEW.event_seq AND r.event_seq<NEW.event_seq
      AND w.high_water=NEW.event_seq AND w.retained_after<NEW.event_seq
      AND NOT EXISTS (SELECT 1 FROM events WHERE seq=NEW.event_seq)
      AND NEW.piece_index<k.piece_count
      AND NOT EXISTS (SELECT 1 FROM selection_heads WHERE execution_id=r.execution_id)
      AND NOT EXISTS (SELECT 1 FROM attempts WHERE execution_id=r.execution_id))
BEGIN SELECT RAISE(ABORT,'invalid completion invalidation'); END;
CREATE TRIGGER protect_invalidation_update BEFORE UPDATE ON completion_invalidations
BEGIN SELECT RAISE(ABORT,'immutable completion invalidation'); END;
CREATE TRIGGER protect_invalidation_delete BEFORE DELETE ON completion_invalidations
BEGIN SELECT RAISE(ABORT,'immutable completion invalidation'); END;

-- A checkpoint event for a ready task retracts coverage. It cannot be a
-- new seal, which requires a bound writer and a confirmed choice.
CREATE TRIGGER guard_invalidation_event AFTER INSERT ON events
WHEN (NEW.kind='checkpoint' AND NEW.creation='ready') OR
     EXISTS (SELECT 1 FROM completion_invalidations WHERE event_seq=NEW.seq)
BEGIN
    SELECT RAISE(ABORT,'inconsistent invalidation event') WHERE NOT EXISTS (
        SELECT 1 FROM completion_invalidations i JOIN retirements r USING(execution_id)
          JOIN executions x USING(execution_id) JOIN tasks t USING(task_id)
         WHERE i.event_seq=NEW.seq AND i.revision=NEW.revision AND x.task_id=NEW.task_id
          AND t.updated_seq=NEW.seq AND t.control_version=NEW.control_version
          AND t.desired=NEW.desired AND r.manifest_id=NEW.manifest_id
          AND NEW.kind='checkpoint' AND NEW.creation='ready' AND NEW.selection_status IS 'pending'
          AND NEW.completion IS NULL AND NEW.selection_version=1 AND NEW.latest_selection_version=1
          AND NEW.frozen=0 AND NEW.released=0 AND NEW.desired!='removed');
END;
