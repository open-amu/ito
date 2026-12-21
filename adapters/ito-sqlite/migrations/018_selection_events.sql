-- The fixed-width receipt still names the task and expected control version.
-- The selection transaction also retains the complete immutable input.
PRAGMA defer_foreign_keys = ON;
CREATE TEMP TABLE v6_operations AS SELECT * FROM operations;
CREATE TEMP TABLE v6_operation_sequence AS SELECT seq FROM sqlite_sequence WHERE name='operations';
DROP TABLE operations;
CREATE TABLE operations (
    operation_id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (operation_id > 0),
    task_id INTEGER NOT NULL REFERENCES tasks,
    principal_id INTEGER NOT NULL REFERENCES principals,
    kind TEXT NOT NULL CHECK (kind IN ('create','remove','pause','resume','select')),
    UNIQUE (operation_id, task_id, principal_id)
) STRICT;
INSERT INTO operations SELECT * FROM v6_operations;
UPDATE sqlite_sequence SET seq=max(seq,(SELECT seq FROM v6_operation_sequence))
WHERE name='operations' AND EXISTS (SELECT 1 FROM v6_operation_sequence);
DROP TABLE temp.v6_operations;
DROP TABLE temp.v6_operation_sequence;
CREATE UNIQUE INDEX one_create_and_remove ON operations(task_id,kind) WHERE kind IN ('create','remove');
CREATE INDEX created_by_principal ON operations(principal_id,task_id) WHERE kind='create';

-- Copy the retained suffix without treating the old table as a pruned log.
-- Historical rows must never pick up a selection from a newer task revision.
DROP TRIGGER advance_retention;
ALTER TABLE events RENAME TO v6_events;
CREATE TABLE events (
    seq INTEGER PRIMARY KEY CHECK (seq > 0),
    task_id INTEGER NOT NULL REFERENCES tasks,
    revision INTEGER NOT NULL CHECK (revision > 0),
    control_version INTEGER NOT NULL CHECK (control_version BETWEEN 1 AND revision),
    kind TEXT NOT NULL CHECK (kind IN ('create','remove','dispatch','uncertain','bound',
                         'rejected','not_applied','quarantine','historical_writer','restore_hold',
                         'pause','resume','paused','resumed','restore_verified','released',
                         'select','selection_confirmed','selection_rejected')),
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
INSERT INTO events (seq,task_id,revision,control_version,kind,desired,creation,frozen,paused,released,recorded_at)
SELECT seq,task_id,revision,control_version,kind,desired,creation,frozen,paused,released,recorded_at FROM v6_events;
DROP TABLE v6_events;
CREATE INDEX unstamped_events ON events(seq) WHERE recorded_at=0;
CREATE TRIGGER advance_retention AFTER DELETE ON events
BEGIN
    UPDATE event_cursor SET retained_after=max(retained_after,OLD.seq) WHERE singleton=1;
END;
