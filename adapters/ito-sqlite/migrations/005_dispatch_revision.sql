-- Only creation attempts correspond to a Task dispatch revision. Other
-- effects, such as stopping an already removed writer, leave it NULL.
ALTER TABLE attempts ADD COLUMN dispatch_revision INTEGER CHECK (dispatch_revision > ordinal);

-- In v1 and v2 a retry was only possible after dispatch, uncertainty and
-- proven absence. Use this invariant once, even if old events were pruned.
UPDATE attempts SET dispatch_revision = 2 + (ordinal - 1) * 3
WHERE effect_id IN (SELECT effect_id FROM outbox WHERE kind = 'create');

CREATE UNIQUE INDEX one_dispatch_per_revision ON attempts(execution_id, dispatch_revision)
WHERE dispatch_revision IS NOT NULL;

CREATE TRIGGER guard_dispatch_revision BEFORE INSERT ON attempts
WHEN (SELECT kind FROM outbox WHERE effect_id = NEW.effect_id) = 'create'
BEGIN
    SELECT RAISE(ABORT, 'creation attempt must record the current task revision')
    WHERE NOT EXISTS (
        SELECT 1 FROM executions x JOIN tasks t USING (task_id)
        WHERE x.execution_id = NEW.execution_id AND t.revision = NEW.dispatch_revision
    );
END;

CREATE TRIGGER immutable_dispatch_revision BEFORE UPDATE OF dispatch_revision, ordinal ON attempts
WHEN NEW.dispatch_revision IS NOT OLD.dispatch_revision OR NEW.ordinal IS NOT OLD.ordinal
BEGIN
    SELECT RAISE(ABORT, 'cannot rewrite dispatch history');
END;
