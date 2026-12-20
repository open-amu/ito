-- A restored snapshot does not account for side effects after its backup.
-- Keep the latest create state readable while preventing another dispatch.
ALTER TABLE tasks ADD COLUMN frozen_after_restore INTEGER NOT NULL DEFAULT 0
    CHECK (frozen_after_restore IN (0,1));

CREATE TRIGGER guard_restored_execution BEFORE INSERT ON attempts
WHEN (SELECT kind FROM outbox WHERE effect_id = NEW.effect_id) = 'create'
    AND EXISTS (SELECT 1 FROM executions x JOIN tasks t USING (task_id)
                WHERE x.execution_id = NEW.execution_id AND t.frozen_after_restore = 1)
BEGIN
    SELECT RAISE(ABORT, 'restored execution requires investigation');
END;
