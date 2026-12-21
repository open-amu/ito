-- A paused restart advances execution identity without forging a user
-- command. Only its first, inherited selection has no operation receipt.
PRAGMA defer_foreign_keys = ON;
ALTER TABLE tasks ADD COLUMN checkpoint_serial INTEGER CHECK(checkpoint_serial>0);
CREATE TEMP TABLE v7_selections AS SELECT * FROM selections;
DROP TABLE selections;
CREATE TABLE selections (
    execution_id INTEGER NOT NULL,
    manifest_id INTEGER NOT NULL,
    selection_version INTEGER NOT NULL CHECK(selection_version>0),
    operation_id INTEGER UNIQUE REFERENCES operations,
    member_count INTEGER NOT NULL CHECK(member_count BETWEEN 1 AND 256),
    PRIMARY KEY(execution_id,selection_version),
    UNIQUE(execution_id,manifest_id,selection_version),
    FOREIGN KEY(execution_id,manifest_id) REFERENCES content_layouts(execution_id,manifest_id)
) STRICT;

INSERT INTO selections SELECT * FROM v7_selections;
DROP TABLE temp.v7_selections;

CREATE TABLE restarts (
    execution_id INTEGER PRIMARY KEY REFERENCES executions,
    origin INTEGER NOT NULL UNIQUE REFERENCES executions,
    serial INTEGER NOT NULL CHECK(serial>0),
    manifest_id INTEGER NOT NULL CHECK(manifest_id>0),
    selection_version INTEGER NOT NULL CHECK(selection_version>0),
    FOREIGN KEY(origin,manifest_id,selection_version)
       REFERENCES selections(execution_id,manifest_id,selection_version),
    CHECK(origin!=execution_id)
) STRICT;
CREATE TRIGGER protect_restart_update BEFORE UPDATE ON restarts
BEGIN SELECT RAISE(ABORT,'immutable restart'); END;
CREATE TRIGGER protect_restart_delete BEFORE DELETE ON restarts
BEGIN SELECT RAISE(ABORT,'immutable restart'); END;
CREATE TRIGGER check_restart BEFORE INSERT ON restarts
BEGIN
    SELECT RAISE(ABORT,'invalid execution handoff') WHERE NOT EXISTS (
        SELECT 1 FROM executions old JOIN executions fresh USING(task_id,instance_id)
        JOIN selection_heads h ON h.execution_id=old.execution_id
        WHERE old.execution_id=NEW.origin AND fresh.execution_id=NEW.execution_id
          AND old.active=0 AND fresh.active=1 AND fresh.generation=old.generation+1
          AND fresh.instance_epoch>old.instance_epoch AND h.pending_version IS NULL
          AND h.confirmed_version=NEW.selection_version);
END;
CREATE TRIGGER check_inherited_selection BEFORE INSERT ON selections
WHEN NEW.operation_id IS NULL
BEGIN
    SELECT RAISE(ABORT,'missing restart') WHERE NEW.selection_version!=1 OR NOT EXISTS (
        SELECT 1 FROM restarts WHERE execution_id=NEW.execution_id AND manifest_id=NEW.manifest_id);
END;
CREATE TRIGGER protect_selections_update BEFORE UPDATE ON selections
BEGIN SELECT RAISE(ABORT,'immutable selections'); END;
CREATE TRIGGER protect_selections_delete BEFORE DELETE ON selections
BEGIN SELECT RAISE(ABORT,'immutable selections'); END;
CREATE TRIGGER check_selection BEFORE INSERT ON selections
BEGIN
    SELECT RAISE(ABORT,'invalid selection version')
      WHERE NEW.selection_version != coalesce((SELECT selection_version+1 FROM selection_heads
            WHERE execution_id=NEW.execution_id AND pending_version IS NULL),1);
    SELECT RAISE(ABORT,'invalid selection operation') WHERE NEW.operation_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM operations JOIN executions USING(task_id)
        WHERE execution_id=NEW.execution_id AND operation_id=NEW.operation_id AND kind='select');
END;

-- Move all file claims before a replacement can receive a binding.
-- Its manifest already exists. Only the origin's immutable file mapping
-- can be inherited before the new content layout exists.
CREATE TEMP TABLE v7_payloads AS SELECT * FROM payloads;
DROP TABLE payloads;
CREATE TABLE payloads (
    execution_id INTEGER NOT NULL REFERENCES file_manifests,
    file_id BLOB NOT NULL CHECK(length(file_id)=8 AND file_id!=zeroblob(8)),
    file_token BLOB NOT NULL CHECK(length(file_token)=16 AND file_token!=zeroblob(16)),
    PRIMARY KEY(execution_id,file_id),
    UNIQUE(execution_id,file_token)
) STRICT;

INSERT INTO payloads SELECT * FROM v7_payloads;
DROP TABLE temp.v7_payloads;
CREATE TRIGGER protect_payloads_update BEFORE UPDATE ON payloads
BEGIN SELECT RAISE(ABORT,'immutable payloads'); END;
CREATE TRIGGER protect_payloads_delete BEFORE DELETE ON payloads
BEGIN SELECT RAISE(ABORT,'immutable payloads'); END;
CREATE TRIGGER check_payload_source BEFORE INSERT ON payloads
WHEN NOT EXISTS (SELECT 1 FROM content_layouts WHERE execution_id=NEW.execution_id)
BEGIN
    SELECT RAISE(ABORT,'invalid inherited payload') WHERE NOT EXISTS (
        SELECT 1 FROM restarts r JOIN payloads p ON p.execution_id=r.origin
        WHERE r.execution_id=NEW.execution_id
          AND p.file_id=NEW.file_id AND p.file_token=NEW.file_token);
END;

DROP TRIGGER advance_retention;
ALTER TABLE events RENAME TO v7_events;
CREATE TABLE events (
    seq INTEGER PRIMARY KEY CHECK (seq > 0),
    task_id INTEGER NOT NULL REFERENCES tasks,
    revision INTEGER NOT NULL CHECK (revision > 0),
    control_version INTEGER NOT NULL CHECK (control_version BETWEEN 1 AND revision),
    kind TEXT NOT NULL CHECK (kind IN ('create','remove','dispatch','uncertain','bound',
                         'rejected','not_applied','quarantine','historical_writer','restore_hold',
                         'pause','resume','paused','resumed','restore_verified','released',
                         'select','selection_confirmed','selection_rejected','checkpoint','restart')),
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
INSERT INTO events SELECT * FROM v7_events;
DROP TABLE v7_events;
CREATE INDEX unstamped_events ON events(seq) WHERE recorded_at=0;
CREATE TRIGGER advance_retention AFTER DELETE ON events
BEGIN
    UPDATE event_cursor SET retained_after=max(retained_after,OLD.seq) WHERE singleton=1;
END;
