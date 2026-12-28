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

-- An inherited record has no version on the replacement writer. An
-- explicit choice there may reuse version one and must drop the record.
CREATE VIEW invalid_completions AS
SELECT t.task_id FROM tasks t LEFT JOIN executions x ON x.task_id=t.task_id AND x.active=1
 LEFT JOIN restarts r ON r.execution_id=x.execution_id
 LEFT JOIN retirements p ON p.execution_id=x.execution_id
 LEFT JOIN checkpoints c ON c.execution_id=CASE WHEN t.checkpoint_serial IS NOT NULL
    THEN x.execution_id ELSE coalesce(r.checkpoint_execution,p.meter_execution) END
    AND c.serial=coalesce(t.checkpoint_serial,r.serial,p.meter_serial)
 WHERE t.completion IS NOT NULL AND (
    c.serial IS NULL OR
    (t.checkpoint_serial IS NOT NULL AND t.completion_version IS NOT c.selection_version) OR
    (t.checkpoint_serial IS NULL AND (coalesce(r.manifest_id,p.manifest_id) IS NULL
       OR EXISTS (SELECT 1 FROM selections s WHERE s.execution_id=x.execution_id
                  AND s.operation_id IS NOT NULL))));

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
