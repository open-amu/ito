-- Store one policy per task. Its last action is only an inspection key.
-- Checkpoint retention can evict the issuing serial without reviving it.
CREATE TABLE sharing_settings (
    task_id INTEGER PRIMARY KEY REFERENCES tasks,
    issued_epoch INTEGER NOT NULL REFERENCES store_epochs,
    execution_id INTEGER NOT NULL,
    binding_id INTEGER NOT NULL,
    manifest_id INTEGER NOT NULL,
    selection_version INTEGER NOT NULL,
    control_version INTEGER NOT NULL CHECK(control_version>0),
    serial INTEGER NOT NULL CHECK(serial>0),
    policy BLOB NOT NULL CHECK(length(policy)=35),
    enabled INTEGER CHECK(enabled IN (0,1)),
    needs_recheck INTEGER NOT NULL CHECK(needs_recheck IN (0,1) AND (needs_recheck=0 OR enabled IS NOT 1)),
    digest BLOB NOT NULL CHECK(length(digest)=32),
    FOREIGN KEY(execution_id,binding_id) REFERENCES bindings(execution_id,binding_id),
    FOREIGN KEY(execution_id,manifest_id,selection_version) REFERENCES selections(execution_id,manifest_id,selection_version)
) STRICT;
CREATE TRIGGER check_sharing_setting BEFORE INSERT ON sharing_settings
BEGIN
    SELECT RAISE(ABORT,'invalid sharing setting') WHERE NOT EXISTS (
        SELECT 1 FROM checkpoints c JOIN executions x USING(execution_id)
        JOIN tasks t USING(task_id)
        JOIN bindings b USING(execution_id,binding_id)
        JOIN store_meta m ON m.singleton=1
        WHERE c.execution_id=NEW.execution_id AND c.binding_id=NEW.binding_id
          AND x.task_id=NEW.task_id AND x.active=1 AND b.active=1
          AND m.store_epoch=NEW.issued_epoch AND c.issued_epoch=NEW.issued_epoch
          AND t.control_version=NEW.control_version AND c.selection_version=NEW.selection_version
          AND c.serial=NEW.serial AND c.serial=1+coalesce(t.checkpoint_serial,0)
          AND c.needs_recheck=NEW.needs_recheck
          AND (NEW.enabled IS NOT 1 OR (t.desired='run' AND b.paused=0)));
END;
CREATE TRIGGER protect_sharing_setting BEFORE UPDATE ON sharing_settings
BEGIN SELECT RAISE(ABORT,'replace the complete setting'); END;

DROP TRIGGER advance_retention;
ALTER TABLE events RENAME TO v9_events;
CREATE TABLE events (
    seq INTEGER PRIMARY KEY CHECK (seq > 0),
    task_id INTEGER NOT NULL REFERENCES tasks,
    revision INTEGER NOT NULL CHECK (revision > 0),
    control_version INTEGER NOT NULL CHECK (control_version BETWEEN 1 AND revision),
    kind TEXT NOT NULL CHECK (kind IN ('create','remove','dispatch','uncertain','bound',
                         'rejected','not_applied','quarantine','historical_writer','restore_hold',
                         'pause','resume','paused','resumed','restore_verified','released',
                         'select','selection_confirmed','selection_rejected','checkpoint','restart','sharing_configured','sharing_enable','sharing_disable')),
    desired TEXT NOT NULL CHECK (desired IN ('run','paused','removed')),
    creation TEXT NOT NULL CHECK (creation IN ('ready','dispatching','uncertain','bound',
                                                'rejected','superseded','quarantined')),
    frozen INTEGER NOT NULL CHECK (frozen IN (0,1)),
    paused INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0,1)),
    released INTEGER NOT NULL DEFAULT 0 CHECK (released IN (0,1) AND (released=0 OR desired='removed')),
    recorded_at INTEGER NOT NULL DEFAULT 0 CHECK (recorded_at>=0),
    manifest_id INTEGER CHECK (manifest_id > 0),
    latest_selection_version INTEGER CHECK (latest_selection_version > 0 AND latest_selection_version < control_version),
    selection_version INTEGER CHECK (selection_version > 0 AND selection_version <= latest_selection_version),
    rejected_version INTEGER CHECK (rejected_version > 0 AND rejected_version <= latest_selection_version),
    selection_status TEXT CHECK (selection_status IN ('pending','confirmed')),
    CHECK ((latest_selection_version IS NULL) = (manifest_id IS NULL)),
    CHECK (selection_version IS NULL OR manifest_id IS NOT NULL),
    CHECK ((kind='selection_rejected') = (rejected_version IS NOT NULL)),
    CHECK (rejected_version IS NULL OR (manifest_id IS NOT NULL AND
        (selection_version IS NULL OR (selection_status='confirmed' AND selection_version < rejected_version)))),
    CHECK ((selection_status IS NULL) = (selection_version IS NULL)),
    CHECK (kind != 'select' OR (selection_status IS 'pending' AND selection_version=latest_selection_version)),
    CHECK (kind != 'selection_confirmed' OR selection_status IS 'confirmed'),
    CHECK (creation != 'quarantined' OR frozen = 1),
    CHECK (kind NOT IN ('historical_writer','restore_hold','quarantine') OR frozen = 1),
    CHECK (kind != 'pause' OR desired = 'paused'),
    CHECK (kind != 'resume' OR desired = 'run'),
    UNIQUE (task_id, revision)
) STRICT;
INSERT INTO events SELECT * FROM v9_events;
DROP TABLE v9_events;
CREATE INDEX unstamped_events ON events(seq) WHERE recorded_at=0;
CREATE TRIGGER advance_retention AFTER DELETE ON events
BEGIN
    UPDATE event_cursor SET retained_after=max(retained_after,OLD.seq) WHERE singleton=1;
END;
