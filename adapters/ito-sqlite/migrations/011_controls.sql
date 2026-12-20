-- Rebuild parent tables in place. Keep foreign keys enabled and defer the
-- temporary gaps until COMMIT. Reinserting each key satisfies existing children.
PRAGMA defer_foreign_keys = ON;

CREATE TEMP TABLE v4_tasks AS SELECT * FROM tasks;
DROP TABLE tasks;
CREATE TABLE tasks (
    task_id INTEGER PRIMARY KEY CHECK (task_id > 0),
    source_id INTEGER NOT NULL CHECK (source_id > 0),
    output_id INTEGER NOT NULL CHECK (output_id > 0),
    desired TEXT NOT NULL CHECK (desired IN ('run','paused','removed')),
    control_version INTEGER NOT NULL CHECK (control_version > 0 AND (desired = 'run' OR control_version > 1)),
    revision INTEGER NOT NULL CHECK (revision >= control_version),
    updated_seq INTEGER NOT NULL UNIQUE CHECK (updated_seq > 0),
    frozen_after_restore INTEGER NOT NULL DEFAULT 0 CHECK (frozen_after_restore IN (0,1)),
    -- Older tasks have never accepted pause or resume. Count requests
    -- since dispatch separately from observations and recovery cycles.
    pause_requests INTEGER NOT NULL DEFAULT 0 CHECK (pause_requests>=0),
    resume_requests INTEGER NOT NULL DEFAULT 0 CHECK (resume_requests>=0),
    pause_changes INTEGER NOT NULL DEFAULT 0 CHECK (pause_changes>=0),
    verified_cycles INTEGER NOT NULL DEFAULT 0 CHECK (verified_cycles>=0),
    released INTEGER NOT NULL DEFAULT 0
        CHECK (released IN (0,1) AND (released=0 OR (desired='removed' AND frozen_after_restore=0))),
    UNIQUE (task_id, output_id)
) STRICT;
INSERT INTO tasks (task_id,source_id,output_id,desired,control_version,revision,updated_seq,frozen_after_restore)
SELECT task_id,source_id,output_id,desired,control_version,revision,updated_seq,frozen_after_restore
FROM v4_tasks;
DROP TABLE temp.v4_tasks;

-- A task may have many pause/resume operations. Preserve the AUTOINCREMENT
-- high water mark even when a previous operation is no longer retained.
CREATE TEMP TABLE v4_operations AS SELECT * FROM operations;
CREATE TEMP TABLE v4_operation_sequence AS SELECT seq FROM sqlite_sequence WHERE name='operations';
DROP TABLE operations;
CREATE TABLE operations (
    operation_id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (operation_id > 0),
    task_id INTEGER NOT NULL REFERENCES tasks,
    principal_id INTEGER NOT NULL REFERENCES principals,
    kind TEXT NOT NULL CHECK (kind IN ('create','remove','pause','resume')),
    UNIQUE (operation_id, task_id, principal_id)
) STRICT;
INSERT INTO operations SELECT * FROM v4_operations;
UPDATE sqlite_sequence SET seq=max(seq,(SELECT seq FROM v4_operation_sequence))
WHERE name='operations' AND EXISTS (SELECT 1 FROM v4_operation_sequence);
DROP TABLE temp.v4_operations;
DROP TABLE temp.v4_operation_sequence;
CREATE UNIQUE INDEX one_create_and_remove ON operations(task_id,kind) WHERE kind IN ('create','remove');
CREATE INDEX created_by_principal ON operations(principal_id,task_id) WHERE kind='create';

ALTER TABLE events RENAME TO v4_events;
CREATE TABLE events (
    seq INTEGER PRIMARY KEY CHECK (seq > 0),
    task_id INTEGER NOT NULL REFERENCES tasks,
    revision INTEGER NOT NULL CHECK (revision > 0),
    control_version INTEGER NOT NULL CHECK (control_version BETWEEN 1 AND revision),
    kind TEXT NOT NULL CHECK (kind IN ('create','remove','dispatch','uncertain','bound',
                         'rejected','not_applied','quarantine','historical_writer','restore_hold',
                         'pause','resume','paused','resumed','restore_verified','released')),
    desired TEXT NOT NULL CHECK (desired IN ('run','paused','removed')),
    creation TEXT NOT NULL CHECK (creation IN ('ready','dispatching','uncertain','bound',
                                                'rejected','superseded','quarantined')),
    frozen INTEGER NOT NULL CHECK (frozen IN (0,1)),
    paused INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0,1)),
    released INTEGER NOT NULL DEFAULT 0 CHECK (released IN (0,1) AND (released=0 OR desired='removed')),
    CHECK (creation != 'quarantined' OR frozen = 1),
    CHECK (kind NOT IN ('historical_writer','restore_hold','quarantine') OR frozen = 1),
    CHECK (kind != 'pause' OR desired = 'paused'),
    CHECK (kind != 'resume' OR desired = 'run'),
    UNIQUE (task_id, revision)
) STRICT;
INSERT INTO events (seq,task_id,revision,control_version,kind,desired,creation,frozen)
SELECT seq,task_id,revision,control_version,kind,desired,creation,frozen FROM v4_events;
DROP TABLE v4_events;

-- A create can dispatch only while running. Its recorded revision already
-- accounts for all prior control changes. Every pre-v5 create dispatched at 1.
ALTER TABLE attempts ADD COLUMN dispatch_control_version INTEGER
    CHECK (dispatch_control_version IS NULL OR (dispatch_revision IS NOT NULL
           AND dispatch_control_version > 0 AND dispatch_control_version < dispatch_revision));
UPDATE attempts SET dispatch_control_version=1 WHERE dispatch_revision IS NOT NULL;
CREATE TRIGGER guard_dispatch_control BEFORE INSERT ON attempts
WHEN NEW.dispatch_revision IS NOT NULL
BEGIN
    SELECT RAISE(ABORT, 'creation attempt must record the current control version')
    WHERE NOT EXISTS (
        SELECT 1 FROM executions x JOIN tasks t USING (task_id)
        WHERE x.execution_id = NEW.execution_id AND t.control_version = NEW.dispatch_control_version
    );
END;
CREATE TRIGGER immutable_dispatch_control BEFORE UPDATE OF dispatch_control_version ON attempts
WHEN NEW.dispatch_control_version IS NOT OLD.dispatch_control_version
BEGIN
    SELECT RAISE(ABORT, 'cannot rewrite dispatch control history');
END;
