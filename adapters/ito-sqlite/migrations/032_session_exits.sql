-- The host attests to termination before retiring the exact writer.
-- Neither a missing lock nor an unfinished stop is such an attestation.
CREATE TABLE session_exits (
    execution_id INTEGER PRIMARY KEY REFERENCES executions,
    binding_id INTEGER NOT NULL UNIQUE,
    issued_epoch INTEGER NOT NULL REFERENCES store_epochs,
    successor_epoch INTEGER NOT NULL CHECK(successor_epoch>0),
    purpose TEXT NOT NULL CHECK(purpose IN ('release','restart')),
    FOREIGN KEY(execution_id,binding_id) REFERENCES bindings(execution_id,binding_id)
) STRICT;

-- These facts survive retirement, checkpoint rotation and later restores.
-- Match only the original confirmed writer. A late conflicting writer keeps
-- its own stop obligation, even after the original task has been released.
CREATE VIEW session_exit_history AS
SELECT e.execution_id,e.binding_id,e.purpose,x.task_id,x.active AS executing,
       b.active AS writing,t.released,t.desired,t.frozen_after_restore
  FROM session_exits e JOIN executions x USING(execution_id)
  JOIN bindings b USING(execution_id,binding_id,instance_id,instance_epoch)
  JOIN tasks t USING(task_id) JOIN file_manifests f USING(execution_id)
  JOIN outbox o USING(execution_id,binding_id)
  JOIN store_epochs v ON v.store_epoch=e.issued_epoch
  LEFT JOIN outbox s ON s.execution_id=e.execution_id AND s.binding_id=e.binding_id AND s.kind='stop'
  LEFT JOIN control_actions a ON a.execution_id=e.execution_id AND a.binding_id=e.binding_id
                              AND a.stop_attempt=s.last_attempt
  LEFT JOIN content_layouts l ON l.execution_id=e.execution_id AND l.binding_id=e.binding_id
  LEFT JOIN selection_heads h ON h.execution_id=l.execution_id
 WHERE o.kind='create' AND o.state='confirmed' AND o.result='applied' AND o.last_attempt=b.attempt
   AND e.successor_epoch>x.instance_epoch AND e.issued_epoch>=(x.execution_id >> 32)
   AND NOT EXISTS (
        SELECT 1 FROM control_actions c WHERE c.binding_id=e.binding_id
          AND (c.state IN ('dispatching','drained') OR c.issued_epoch>e.issued_epoch))
   AND ((e.purpose='release' AND t.desired='removed' AND (
             (s.state='ready' AND (s.last_attempt IS NULL OR a.state IN ('not_applied','unpublished')))
          OR (s.state='uncertain' AND a.state='uncertain')
          OR (s.state='confirmed' AND s.result='applied' AND a.state='stopping')))
     OR (e.purpose='restart' AND s.effect_id IS NULL AND h.confirmed_version IS NOT NULL
         AND h.pending_version>h.confirmed_version AND NOT EXISTS (
             SELECT 1 FROM control_actions p WHERE p.binding_id=e.binding_id
               AND p.superseded_epoch IS NULL AND p.state IN ('uncertain','stopping')
               AND (p.kind!='select' OR p.manifest_id IS NOT l.manifest_id
                    OR p.selection_version IS NOT h.pending_version OR p.issued_epoch!=e.issued_epoch))));

-- INSERT OR REPLACE must not rewrite a witness, even when recursive
-- delete triggers are disabled.
CREATE TRIGGER preserve_session_exit BEFORE INSERT ON session_exits
WHEN EXISTS (SELECT 1 FROM session_exits
             WHERE execution_id=NEW.execution_id OR binding_id=NEW.binding_id)
BEGIN SELECT RAISE(ABORT,'duplicate session exit'); END;
CREATE TRIGGER protect_session_exit_update BEFORE UPDATE ON session_exits
BEGIN SELECT RAISE(ABORT,'immutable session exit'); END;
CREATE TRIGGER protect_session_exit_delete BEFORE DELETE ON session_exits
BEGIN SELECT RAISE(ABORT,'immutable session exit'); END;

-- A closed lifetime can retain partial pages. No later progress may
-- complete them, even when a receipt addresses a once-valid stop key.
CREATE TRIGGER freeze_exit_action BEFORE UPDATE OF state,child_count ON control_actions
WHEN EXISTS (SELECT 1 FROM session_exits e WHERE e.binding_id=OLD.binding_id)
BEGIN SELECT RAISE(ABORT,'retired session'); END;
CREATE TRIGGER freeze_exit_new_slot BEFORE INSERT ON control_children
WHEN EXISTS (SELECT 1 FROM control_actions a JOIN session_exits e USING(binding_id)
             WHERE a.control_id=NEW.control_id)
BEGIN SELECT RAISE(ABORT,'retired session'); END;
CREATE TRIGGER freeze_exit_slot BEFORE UPDATE ON control_children
WHEN EXISTS (SELECT 1 FROM control_actions a JOIN session_exits e USING(binding_id)
             WHERE a.control_id=OLD.control_id)
BEGIN SELECT RAISE(ABORT,'retired session'); END;

-- Check transient preconditions before the same transaction changes any
-- binding, claim or execution. Only a sealed choice can pass to a successor.
CREATE TRIGGER guard_session_exit AFTER INSERT ON session_exits
BEGIN
    SELECT RAISE(ABORT,'invalid session exit') WHERE NOT EXISTS (
        SELECT 1 FROM session_exit_history h JOIN claims c USING(execution_id,task_id)
          JOIN store_meta m ON m.store_epoch=NEW.issued_epoch
          JOIN recovery_barrier v ON v.store_epoch=m.store_epoch
         WHERE h.execution_id=NEW.execution_id AND v.verified=1
           AND h.executing=1 AND h.writing=1 AND h.released=0 AND h.frozen_after_restore=0
           AND NOT EXISTS (SELECT 1 FROM bindings WHERE execution_id=NEW.execution_id
                           AND binding_id!=NEW.binding_id)
           AND NOT EXISTS (SELECT 1 FROM quarantines WHERE execution_id=NEW.execution_id)
           AND (h.purpose='release' OR (h.desired!='removed' AND EXISTS (
               SELECT 1 FROM checkpoints k JOIN selection_heads p USING(execution_id)
                WHERE k.execution_id=h.execution_id AND k.binding_id=h.binding_id
                  AND k.issued_epoch=NEW.issued_epoch AND k.selection_version=p.confirmed_version))));
END;

-- A direct handoff may leave a newer request unanswered. Keep the old
-- confirmation and require the exact successor named by the witness.
DROP VIEW restart_links;
CREATE VIEW restart_links AS
SELECT r.execution_id,r.checkpoint_execution AS source,r.serial,r.selection_version
  FROM restarts r JOIN executions x USING(execution_id)
  JOIN executions old ON old.execution_id=r.origin
  JOIN outbox o ON o.execution_id=r.origin AND o.kind='create'
  LEFT JOIN selection_heads h ON h.execution_id=r.origin
 WHERE x.task_id=old.task_id AND old.active=0 AND x.instance_id=old.instance_id
   AND x.generation=old.generation+1 AND x.instance_epoch>old.instance_epoch
   AND ((r.checkpoint_execution=r.origin AND h.confirmed_version=r.selection_version
          AND (h.pending_version IS NULL OR EXISTS (
              SELECT 1 FROM session_exits e WHERE e.execution_id=r.origin AND e.purpose='restart'
                AND e.issued_epoch=(x.execution_id >> 32) AND e.successor_epoch=x.instance_epoch)))
     OR (r.checkpoint_execution!=r.origin AND EXISTS (
            SELECT 1 FROM restarts p WHERE p.execution_id=r.origin
             AND p.checkpoint_execution=r.checkpoint_execution AND p.serial=r.serial
             AND p.manifest_id=r.manifest_id AND p.selection_version=r.selection_version)
         AND ((o.result='applied' AND h.selection_version=1
               AND (h.pending_version=1 OR h.confirmed_version=1))
           OR (o.state='ready' AND h.execution_id IS NULL AND EXISTS (
               SELECT 1 FROM evidence e WHERE e.execution_id=r.origin
                 AND e.attempt=o.last_attempt AND e.source='projection' AND e.kind='not_applied')))));
