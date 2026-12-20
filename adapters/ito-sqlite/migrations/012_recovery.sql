-- The restored store may be missing whole executions. Even an empty backup
-- must account for writers outside the snapshot before dispatch can resume.
CREATE TABLE recovery_barrier (
    singleton INTEGER PRIMARY KEY CHECK (singleton=1),
    store_epoch INTEGER NOT NULL REFERENCES store_epochs,
    verified INTEGER NOT NULL CHECK (verified IN (0,1))
) STRICT;
INSERT INTO recovery_barrier
SELECT 1, store_epoch, NOT EXISTS (SELECT 1 FROM store_epochs WHERE reason='restored')
FROM store_meta;

CREATE INDEX interrupted_creates ON outbox(effect_id)
    WHERE kind='create' AND state='dispatching';

-- A task's last dispatch revision already includes earlier recovery cycles.
-- Counters survive event pruning. Pause and resume confirmations alternate.
ALTER TABLE tasks ADD COLUMN verified_cycles INTEGER NOT NULL DEFAULT 0 CHECK (verified_cycles>=0);
ALTER TABLE tasks ADD COLUMN pause_changes INTEGER NOT NULL DEFAULT 0 CHECK (pause_changes>=0);
ALTER TABLE tasks ADD COLUMN released INTEGER NOT NULL DEFAULT 0
    CHECK (released IN (0,1) AND (released=0 OR (desired='removed' AND frozen_after_restore=0)));
ALTER TABLE events ADD COLUMN paused INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0,1));
ALTER TABLE events ADD COLUMN released INTEGER NOT NULL DEFAULT 0
    CHECK (released IN (0,1) AND (released=0 OR desired='removed'));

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
