-- An explicit recheck can change the physical object of a selected
-- file only under an unsent claim. Keep the logical token, selection
-- history and all previously recorded checkpoint fingerprints intact.
CREATE TRIGGER protect_saved_file BEFORE UPDATE ON saved_files
WHEN NEW.task_id!=OLD.task_id OR NEW.file_id!=OLD.file_id OR NEW.file_token!=OLD.file_token
  OR NEW.parent_token!=OLD.parent_token
  OR NEW.object_token IN (OLD.object_token,OLD.file_token) OR NEW.digest=OLD.digest
  OR substr(NEW.path,1,instr(NEW.path,'/'))!=substr(OLD.path,1,instr(OLD.path,'/'))
  OR EXISTS (SELECT 1 FROM saved_files WHERE task_id=NEW.task_id AND file_id!=OLD.file_id
             AND (path=NEW.path OR file_token=NEW.object_token OR object_token=NEW.object_token))
  OR NOT EXISTS (
      SELECT 1 FROM tasks t JOIN executions x USING(task_id)
        JOIN claims c USING(task_id,execution_id)
        JOIN recheck_requests r ON r.task_id=t.task_id AND r.control_version=t.control_version
        JOIN store_meta s ON s.singleton=1
        JOIN recovery_barrier b ON b.store_epoch=s.store_epoch
        JOIN payloads p ON p.execution_id=x.execution_id
        JOIN payload_claims pc ON pc.execution_id=x.execution_id AND pc.file_token=p.file_token
        JOIN outbox o ON o.execution_id=x.execution_id
        LEFT JOIN selection_heads l ON l.execution_id=x.execution_id
        LEFT JOIN execution_handoffs h ON h.execution_id=x.execution_id
        JOIN selection_members m
          ON m.execution_id=coalesce(l.execution_id,h.selection_execution)
         AND m.selection_version=CASE WHEN l.execution_id IS NULL THEN h.selection_version
                                     ELSE l.pending_version END
         AND m.file_id=p.file_id
       WHERE t.task_id=NEW.task_id AND x.active=1 AND t.released=0
         AND t.desired!='removed' AND t.frozen_after_restore=0 AND t.recheck='queued'
         AND r.finished_seq IS NULL AND b.verified=1
         AND o.kind='create' AND o.state='ready' AND o.last_attempt IS NULL
         AND NOT EXISTS (SELECT 1 FROM attempts a WHERE a.execution_id=x.execution_id)
         AND NOT EXISTS (SELECT 1 FROM bindings b WHERE b.execution_id=x.execution_id)
         AND p.file_token=NEW.file_token AND hex(p.file_id)=printf('%016X',NEW.file_id))
BEGIN SELECT RAISE(ABORT,'invalid saved file replacement'); END;
