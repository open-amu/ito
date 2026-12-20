-- The restored store may be missing whole executions. Even an empty backup
-- must account for writers outside the snapshot before dispatch can resume.
CREATE TABLE recovery_barrier (
    singleton INTEGER PRIMARY KEY CHECK (singleton=1),
    store_epoch INTEGER NOT NULL REFERENCES store_epochs,
    verified INTEGER NOT NULL CHECK (verified IN (0,1))
) STRICT;
-- No previous format recorded a complete profile survey. Any restore in
-- the old history needs one independent verification upon upgrade.
INSERT INTO recovery_barrier
SELECT 1, store_epoch, NOT EXISTS (SELECT 1 FROM store_epochs WHERE reason='restored')
FROM store_meta;

CREATE INDEX interrupted_creates ON outbox(effect_id)
    WHERE kind='create' AND state='dispatching';

-- A pending retry must survive host replacement without masquerading as an
-- inconclusive observation. Older rows have no cooldown to preserve.
ALTER TABLE inventories ADD COLUMN deferred_at INTEGER NOT NULL DEFAULT 0
    CHECK (deferred_at >= 0 AND (claimed = 0 OR deferred_at = 0));

-- Older histories may have used attempt numbers the backup never saw.
-- Partition new deliveries of inherited executions by the active store epoch.
CREATE TRIGGER guard_recovery_barrier BEFORE INSERT ON attempts
WHEN (SELECT kind FROM outbox WHERE effect_id=NEW.effect_id)='create'
BEGIN
    SELECT RAISE(ABORT, 'unsafe create after recovery')
    WHERE NOT EXISTS (
        SELECT 1 FROM recovery_barrier r JOIN store_meta m USING(store_epoch)
        JOIN store_epochs h USING(store_epoch)
        WHERE r.verified=1 AND (NEW.attempt >> 32) <= r.store_epoch
          AND (h.reason <> 'restored' OR (NEW.execution_id >> 32) = r.store_epoch
               OR (NEW.attempt >> 32) = r.store_epoch)
    );
END;

-- Keep raw correlation keys for unmatched observations outside the trusted
-- evidence graph. Retransmission of the same fact is idempotent.
CREATE TABLE unmatched_creates (
    store_epoch INTEGER NOT NULL REFERENCES store_epochs,
    task_id INTEGER NOT NULL,
    execution_id INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    instance_id INTEGER NOT NULL,
    instance_epoch INTEGER NOT NULL,
    attempt INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('unknown','bound','rejected','absent')),
    detail INTEGER NOT NULL,
    PRIMARY KEY (store_epoch,task_id,execution_id,generation,instance_id,instance_epoch,attempt,kind,detail)
) STRICT, WITHOUT ROWID;
