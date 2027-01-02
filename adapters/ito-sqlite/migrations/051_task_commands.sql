-- Extend the operation and event discriminants within the v16 to v17
-- transaction. Keep the committed script for sharing intact. SQLite
-- requires both tables to be rebuilt to extend their CHECK constraints.
PRAGMA defer_foreign_keys = ON;
DROP VIEW watch_events;
CREATE TEMP TABLE prior_operations AS SELECT * FROM operations;
CREATE TEMP TABLE prior_operation_sequence AS SELECT seq FROM sqlite_sequence WHERE name='operations';
DROP TABLE operations;
CREATE TABLE operations (
    operation_id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (operation_id > 0),
    task_id INTEGER NOT NULL REFERENCES tasks,
    principal_id INTEGER NOT NULL REFERENCES principals,
    kind TEXT NOT NULL CHECK (kind IN ('create','remove','pause','resume','select','recheck','configure_sharing','configure_task')),
    UNIQUE (operation_id, task_id, principal_id)
) STRICT;
INSERT INTO operations SELECT * FROM prior_operations;
UPDATE sqlite_sequence SET seq=max(seq,(SELECT seq FROM prior_operation_sequence))
WHERE name='operations' AND EXISTS (SELECT 1 FROM prior_operation_sequence);
DROP TABLE temp.prior_operations;
DROP TABLE temp.prior_operation_sequence;
CREATE UNIQUE INDEX one_create_and_remove ON operations(task_id,kind) WHERE kind IN ('create','remove');
CREATE INDEX created_by_principal ON operations(principal_id,task_id) WHERE kind='create';

CREATE INDEX prior_selection_intent ON operations(task_id,operation_id) WHERE kind IN ('pause','resume');

CREATE INDEX last_other_command ON operations(task_id,operation_id)
    WHERE kind NOT IN ('configure_sharing','configure_task');

CREATE TEMP TABLE previous_events AS SELECT * FROM events;
DROP TABLE events;
CREATE TABLE events (
    seq INTEGER PRIMARY KEY CHECK (seq > 0),
    task_id INTEGER NOT NULL REFERENCES tasks,
    revision INTEGER NOT NULL CHECK (revision > 0),
    control_version INTEGER NOT NULL CHECK (control_version BETWEEN 1 AND revision),
    kind TEXT NOT NULL CHECK (kind IN ('create','remove','dispatch','uncertain','bound',
                         'rejected','not_applied','quarantine','historical_writer','restore_hold',
                         'pause','resume','paused','resumed','restore_verified','released',
                         'select','selection_confirmed','selection_rejected','checkpoint','restart','retire','sharing_configured','sharing_enable','sharing_disable',
                         'recheck','replace_missing','rechecked','configure_sharing','configure_task')),
    desired TEXT NOT NULL CHECK (desired IN ('run','paused','removed')),
    creation TEXT NOT NULL CHECK (creation IN ('ready','dispatching','uncertain','bound',
                                                'rejected','superseded','quarantined')),
    frozen INTEGER NOT NULL CHECK (frozen IN (0,1)),
    paused INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0,1)),
    released INTEGER NOT NULL DEFAULT 0 CHECK (released IN (0,1) AND (released=0 OR desired='removed')),
    recorded_at INTEGER NOT NULL DEFAULT 0 CHECK (recorded_at>=0),
    manifest_id INTEGER CHECK (manifest_id > 0),
    latest_selection_version INTEGER CHECK (latest_selection_version > 0 AND latest_selection_version <= control_version),
    selection_version INTEGER CHECK (selection_version > 0 AND selection_version <= latest_selection_version),
    rejected_version INTEGER CHECK (rejected_version > 0 AND rejected_version <= latest_selection_version),
    selection_status TEXT CHECK (selection_status IN ('pending','confirmed')),
    completion TEXT
    CHECK(completion IN ('incomplete','wanted_only','all_verified'))
    CHECK(completion IS NULL OR selection_version IS NOT NULL),
    verified_bytes INTEGER
    CHECK((verified_bytes IS NULL)=(completion IS NULL))
    CHECK(verified_bytes>=0),
    wanted_bytes INTEGER
    CHECK((wanted_bytes IS NULL)=(completion IS NULL))
    CHECK(verified_bytes<=wanted_bytes)
    CHECK((completion='incomplete')=(verified_bytes<wanted_bytes)),
    recheck_requested INTEGER NOT NULL DEFAULT 0
    CHECK(recheck_requested IN (0,1) AND (desired!='removed' OR recheck_requested=0))
    CHECK(kind NOT IN ('recheck','replace_missing') OR recheck_requested=1)
    CHECK(kind!='rechecked' OR recheck_requested=0),
    setting_digest BLOB CHECK (length(setting_digest)=32)
        CHECK ((kind IN ('configure_sharing','configure_task'))=(setting_digest IS NOT NULL)),
    CHECK(kind NOT IN ('configure_sharing','configure_task') OR (desired!='removed' AND recheck_requested=0 AND control_version>1)),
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
    CHECK (kind!='retire' OR (creation='ready' AND desired!='removed' AND frozen=0
        AND (latest_selection_version IS NULL OR (latest_selection_version=1 AND selection_status IS 'pending')))),
    UNIQUE (task_id, revision)
) STRICT;
INSERT INTO events SELECT * FROM previous_events;
DROP TABLE temp.previous_events;

-- Reinstall the event guards under distinct names with the original checks.
CREATE INDEX unstamped_events ON events(seq) WHERE recorded_at=0;
CREATE TRIGGER advance_retention_with_settings AFTER DELETE ON events
BEGIN
    UPDATE event_cursor SET retained_after=max(retained_after,OLD.seq) WHERE singleton=1;
END;

CREATE TRIGGER guard_completion_event_with_settings AFTER INSERT ON events
WHEN EXISTS (SELECT 1 FROM conflicting_completions WHERE task_id=NEW.task_id)
BEGIN SELECT RAISE(ABORT,'inconsistent completion event'); END;

CREATE TRIGGER protect_completion_event_with_settings BEFORE UPDATE OF completion,verified_bytes,wanted_bytes ON events
WHEN (NEW.completion,NEW.verified_bytes,NEW.wanted_bytes)
     IS NOT (OLD.completion,OLD.verified_bytes,OLD.wanted_bytes)
BEGIN SELECT RAISE(ABORT,'immutable completion event'); END;

-- Ready checkpoints still require a matching invalidation.
CREATE TRIGGER guard_rebuilt_invalidation_event_with_settings AFTER INSERT ON events
WHEN (NEW.kind='checkpoint' AND NEW.creation='ready') OR
     EXISTS (SELECT 1 FROM completion_invalidations WHERE event_seq=NEW.seq)
BEGIN
    SELECT RAISE(ABORT,'inconsistent invalidation event') WHERE NOT EXISTS (
        SELECT 1 FROM completion_invalidations i JOIN retirements r USING(execution_id)
          JOIN executions x USING(execution_id) JOIN tasks t USING(task_id)
         WHERE i.event_seq=NEW.seq AND i.revision=NEW.revision AND x.task_id=NEW.task_id
          AND t.updated_seq=NEW.seq AND t.control_version=NEW.control_version
          AND t.desired=NEW.desired AND r.manifest_id=NEW.manifest_id
          AND NEW.kind='checkpoint' AND NEW.creation='ready' AND NEW.selection_status IS 'pending'
          AND NEW.completion IS NULL AND NEW.selection_version=1 AND NEW.latest_selection_version=1
          AND NEW.frozen=0 AND NEW.released=0 AND NEW.desired!='removed');
END;

CREATE TRIGGER guard_host_event_with_settings BEFORE INSERT ON events
WHEN NEW.kind='create' AND (NEW.desired='paused' OR NEW.selection_version IS NOT NULL
     OR EXISTS (SELECT 1 FROM host_tasks h WHERE h.task_id=NEW.task_id))
BEGIN
    SELECT RAISE(ABORT,'missing initial selection') WHERE NOT EXISTS (
        SELECT 1 FROM host_tasks h JOIN receipts r USING(operation_id,task_id,principal_id)
         JOIN selections s USING(operation_id) JOIN selection_heads p USING(execution_id,selection_version)
         JOIN executions x USING(execution_id,task_id) JOIN task_titles n USING(task_id)
        WHERE h.task_id=NEW.task_id AND x.generation=1 AND r.seq=NEW.seq
          AND NEW.revision=1 AND NEW.control_version=1 AND NEW.creation='ready'
          AND NEW.desired=CASE WHEN h.paused=1 THEN 'paused' ELSE 'run' END
          AND NEW.paused=0 AND NEW.frozen=0 AND NEW.released=0 AND NEW.completion IS NULL
          AND NEW.manifest_id=s.manifest_id AND NEW.selection_version=1 AND NEW.selection_status='pending'
          AND s.selection_version=p.pending_version AND p.pending_version=1
          AND (h.all_files=0 OR s.member_count=n.file_count));
END;
CREATE TRIGGER guard_event_choice_with_settings BEFORE INSERT ON events
WHEN NEW.latest_selection_version=NEW.control_version AND NOT EXISTS (
    SELECT 1 FROM host_tasks WHERE task_id=NEW.task_id)
BEGIN SELECT RAISE(ABORT,'unearned selection version'); END;

CREATE TRIGGER guard_policy_setting_event BEFORE INSERT ON events
WHEN NEW.kind='configure_sharing' AND NOT EXISTS (
    SELECT 1 FROM sharing_intents i JOIN receipts r USING(operation_id,task_id,control_version)
     WHERE i.task_id=NEW.task_id AND i.control_version=NEW.control_version
       AND r.revision=NEW.revision AND r.seq=NEW.seq)
BEGIN SELECT RAISE(ABORT,'missing sharing intent'); END;

CREATE TRIGGER protect_setting_event BEFORE UPDATE OF kind,setting_digest ON events
WHEN NEW.kind IS NOT OLD.kind OR NEW.setting_digest IS NOT OLD.setting_digest
BEGIN SELECT RAISE(ABORT,'immutable event identity'); END;

-- A row that lost both the kind and its proof still belongs to the
-- original command. Receipts have a unique index on the sequence.
CREATE VIEW watch_events AS
SELECT e.*,(SELECT o.kind FROM receipts r JOIN operations o USING(operation_id)
                   WHERE r.seq=e.seq AND o.kind IN ('configure_sharing','configure_task')) AS setting_command
FROM events e;
