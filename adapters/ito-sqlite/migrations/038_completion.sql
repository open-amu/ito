-- Older seals have no recorded result. Neither an existing bitmap nor a
-- retirement preserving only the meter identifies a trustworthy completion.
ALTER TABLE tasks ADD COLUMN completion TEXT
    CHECK(completion IN ('incomplete','wanted_only','all_verified'));
ALTER TABLE tasks ADD COLUMN completion_version INTEGER
    CHECK(completion_version>0 AND completion_version<control_version)
    CHECK((completion_version IS NOT NULL)=(completion IS NOT NULL AND checkpoint_serial IS NOT NULL));
ALTER TABLE events ADD COLUMN completion TEXT
    CHECK(completion IN ('incomplete','wanted_only','all_verified'))
    CHECK(completion IS NULL OR selection_version IS NOT NULL);

-- The meter can outlive the selection. Only the source's confirmed
-- choice and latest serial can supply an inherited result. Each handoff
-- checks its own default members, so any explicit choice in a later
-- generation breaks inheritance even if it reused version one. A default
-- may still await readback. An unanswered restart has no local head and
-- passes on the original selection directly.
CREATE VIEW invalid_completions AS
SELECT t.task_id FROM tasks t LEFT JOIN executions x ON x.task_id=t.task_id AND x.active=1
 LEFT JOIN restarts r ON r.execution_id=x.execution_id
 LEFT JOIN retirements p ON p.execution_id=x.execution_id
 LEFT JOIN checkpoints c ON c.execution_id=CASE WHEN t.checkpoint_serial IS NOT NULL
    THEN x.execution_id ELSE coalesce(r.checkpoint_execution,p.meter_execution) END
    AND c.serial=coalesce(t.checkpoint_serial,r.serial,p.meter_serial)
 LEFT JOIN executions source ON source.execution_id=c.execution_id
 LEFT JOIN selection_heads original ON original.execution_id=c.execution_id
 WHERE t.completion IS NOT NULL AND (
    c.serial IS NULL OR
    (t.checkpoint_serial IS NOT NULL AND t.completion_version IS NOT c.selection_version) OR
    (t.checkpoint_serial IS NULL AND (coalesce(r.manifest_id,p.manifest_id) IS NULL
       OR source.task_id IS NOT t.task_id OR source.generation>=x.generation
       OR original.pending_version IS NOT NULL OR original.confirmed_version IS NOT c.selection_version
       OR EXISTS (SELECT 1 FROM checkpoints newer
                   WHERE newer.execution_id=c.execution_id AND newer.serial>c.serial)
       OR EXISTS (
           SELECT 1 FROM executions step
             LEFT JOIN selection_heads h ON h.execution_id=step.execution_id
             LEFT JOIN retirements edge ON edge.origin=step.execution_id
            WHERE step.task_id=t.task_id AND step.generation>source.generation AND (
               EXISTS (SELECT 1 FROM selections s WHERE s.execution_id=step.execution_id
                        AND s.operation_id IS NOT NULL)
               OR (h.execution_id IS NOT NULL AND
                   (h.selection_version<>1 OR coalesce(h.pending_version,h.confirmed_version) IS NOT 1))
               OR (edge.execution_id IS NOT NULL AND (
                   edge.selection_execution IS NOT coalesce(h.execution_id,c.execution_id)
                   OR edge.selection_version IS NOT coalesce(h.selection_version,c.selection_version))))))));

CREATE TRIGGER guard_completion AFTER UPDATE OF checkpoint_serial,completion,completion_version ON tasks
WHEN NEW.completion IS NOT NULL AND EXISTS (SELECT 1 FROM invalid_completions WHERE task_id=NEW.task_id)
BEGIN SELECT RAISE(ABORT,'invalid checkpoint completion'); END;

-- A rejected replacement can expose the previous seal again. Compare
-- against the effective choice, never the highest accepted version.
CREATE VIEW conflicting_completions AS
SELECT t.task_id FROM tasks t JOIN events e ON t.updated_seq=e.seq AND e.task_id=t.task_id
 WHERE e.completion IS NOT CASE WHEN e.selection_version IS NOT NULL
   AND (t.completion_version IS NULL OR t.completion_version=e.selection_version) THEN t.completion END;
CREATE TRIGGER guard_completion_event AFTER INSERT ON events
WHEN EXISTS (SELECT 1 FROM conflicting_completions WHERE task_id=NEW.task_id)
BEGIN SELECT RAISE(ABORT,'inconsistent completion event'); END;

CREATE TRIGGER protect_completion_event BEFORE UPDATE OF completion ON events
WHEN NEW.completion IS NOT OLD.completion
BEGIN SELECT RAISE(ABORT,'immutable completion event'); END;
