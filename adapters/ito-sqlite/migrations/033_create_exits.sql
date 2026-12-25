-- Death settles custody, not the result of create. Keep the unanswered
-- outbox and every earlier attempt. No binding or negative proof is invented.
CREATE TABLE create_exits (
    execution_id INTEGER PRIMARY KEY REFERENCES executions,
    attempt INTEGER NOT NULL CHECK(attempt>0),
    issued_epoch INTEGER NOT NULL REFERENCES store_epochs,
    successor_epoch INTEGER NOT NULL CHECK(successor_epoch>0),
    purpose TEXT NOT NULL CHECK(purpose IN ('release','restart')),
    FOREIGN KEY(execution_id,attempt) REFERENCES attempts(execution_id,attempt)
) STRICT;

CREATE TRIGGER preserve_create_exit BEFORE INSERT ON create_exits
WHEN EXISTS (SELECT 1 FROM create_exits WHERE execution_id=NEW.execution_id)
BEGIN SELECT RAISE(ABORT,'duplicate create exit'); END;
CREATE TRIGGER protect_create_exit_update BEFORE UPDATE ON create_exits
BEGIN SELECT RAISE(ABORT,'immutable create exit'); END;
CREATE TRIGGER protect_create_exit_delete BEFORE DELETE ON create_exits
BEGIN SELECT RAISE(ABORT,'immutable create exit'); END;

-- Keep the same identity checks during the handoff and on every reopen.
CREATE VIEW create_exit_history AS
SELECT e.*,t.task_id,t.desired,t.released,t.frozen_after_restore,x.active,i.status,i.claimed,
       i.revision AS inventory_revision,t.revision AS task_revision
  FROM create_exits e JOIN executions x USING(execution_id)
  JOIN tasks t USING(task_id) JOIN file_manifests f USING(execution_id)
  JOIN store_epochs v ON v.store_epoch=e.issued_epoch
  JOIN attempts a USING(execution_id,attempt,instance_id,instance_epoch,generation)
  JOIN outbox o USING(execution_id,effect_id)
  JOIN inventories i USING(execution_id,attempt)
 WHERE o.kind='create' AND o.state='uncertain' AND o.last_attempt=e.attempt
   AND a.was_uncertain=1 AND a.dispatch_revision IS NOT NULL
   AND e.successor_epoch>x.instance_epoch AND e.issued_epoch>=(x.execution_id >> 32)
   AND NOT EXISTS (SELECT 1 FROM bindings WHERE execution_id=e.execution_id)
   AND NOT EXISTS (SELECT 1 FROM quarantines WHERE execution_id=e.execution_id)
   AND NOT EXISTS (SELECT 1 FROM evidence WHERE execution_id=e.execution_id
                   AND attempt=e.attempt AND source='projection');

CREATE TRIGGER guard_create_exit AFTER INSERT ON create_exits
BEGIN
    SELECT RAISE(ABORT,'invalid create exit') WHERE NOT EXISTS (
        SELECT 1 FROM create_exit_history h JOIN claims c USING(execution_id,task_id)
          JOIN store_meta m ON m.store_epoch=h.issued_epoch
          JOIN recovery_barrier v ON v.store_epoch=m.store_epoch
         WHERE h.execution_id=NEW.execution_id AND v.verified=1
           AND h.active=1 AND h.released=0 AND h.frozen_after_restore=0
           AND h.claimed=0 AND h.inventory_revision<=h.task_revision
           AND (h.status='suspended' OR (h.status='pending' AND h.inventory_revision=h.task_revision))
           AND ((h.purpose='release' AND h.desired='removed')
             OR (h.purpose='restart' AND h.desired!='removed' AND EXISTS (
                   SELECT 1 FROM restart_sources s WHERE s.execution_id=h.execution_id
                     AND s.issued_epoch=h.issued_epoch))));
END;

-- Bind the new handoff to the exact predecessor, original selection
-- and serial. The old bitmap can retire after the first successful recheck.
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
           OR (o.state='uncertain' AND h.execution_id IS NULL AND EXISTS (
               SELECT 1 FROM create_exit_history e WHERE e.execution_id=r.origin
                 AND e.purpose='restart' AND e.attempt=o.last_attempt
                 AND e.successor_epoch=x.instance_epoch AND e.issued_epoch=(x.execution_id >> 32)
                 AND e.status='cancelled' AND e.claimed=0))
           OR (o.state='ready' AND h.execution_id IS NULL AND EXISTS (
               SELECT 1 FROM evidence e WHERE e.execution_id=r.origin
                 AND e.attempt=o.last_attempt AND e.source='projection' AND e.kind='not_applied')))));

-- An exit alone is insufficient for shutdown. The transition must also
-- have returned the claim or moved it to the next execution.
CREATE VIEW committed_create_exits AS
SELECT h.execution_id,h.attempt,h.purpose FROM create_exit_history h
 LEFT JOIN restarts r ON r.origin=h.execution_id
 LEFT JOIN restart_links l ON l.execution_id=r.execution_id
 WHERE h.status='cancelled' AND h.claimed=0
   AND NOT EXISTS (SELECT 1 FROM claims WHERE execution_id=h.execution_id)
   AND ((h.purpose='release' AND h.active=1 AND h.released=1 AND h.desired='removed'
         AND h.frozen_after_restore=0 AND r.execution_id IS NULL
         AND NOT EXISTS (SELECT 1 FROM claims WHERE task_id=h.task_id))
     OR (h.purpose='restart' AND h.active=0 AND l.source!=h.execution_id));
