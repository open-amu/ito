-- A managed add is one command and one visible revision. A selection
-- can now have the same version as its task, including after a seal.
-- Keep the original table names for every external trigger and view.
PRAGMA defer_foreign_keys = ON;
CREATE TEMP TABLE previous_tasks AS SELECT * FROM tasks;
CREATE TEMP TABLE previous_events AS SELECT * FROM events;
DROP TABLE events;
DROP TABLE tasks;
CREATE TABLE tasks (
    task_id INTEGER PRIMARY KEY CHECK (task_id > 0),
    source_id INTEGER NOT NULL CHECK (source_id > 0),
    output_id INTEGER NOT NULL CHECK (output_id > 0),
    desired TEXT NOT NULL CHECK (desired IN ('run','paused','removed')),
    control_version INTEGER NOT NULL CHECK (control_version > 0 AND (desired != 'removed' OR control_version > 1)),
    revision INTEGER NOT NULL CHECK (revision >= control_version),
    updated_seq INTEGER NOT NULL UNIQUE CHECK (updated_seq > 0),
    frozen_after_restore INTEGER NOT NULL DEFAULT 0 CHECK (frozen_after_restore IN (0,1)),
    -- Count only user commands since dispatch. Initial pause is carried
    -- by the original receipt and consumes no separate command.
    pause_requests INTEGER NOT NULL DEFAULT 0 CHECK (pause_requests>=0),
    resume_requests INTEGER NOT NULL DEFAULT 0 CHECK (resume_requests>=0),
    pause_changes INTEGER NOT NULL DEFAULT 0 CHECK (pause_changes>=0),
    verified_cycles INTEGER NOT NULL DEFAULT 0 CHECK (verified_cycles>=0),
    released INTEGER NOT NULL DEFAULT 0
        CHECK (released IN (0,1) AND (released=0 OR (desired='removed' AND frozen_after_restore=0))),
    checkpoint_serial INTEGER CHECK(checkpoint_serial>0),
    completion TEXT
    CHECK(completion IN ('incomplete','wanted_only','all_verified')),
    completion_version INTEGER
    CHECK(completion_version>0 AND completion_version<=control_version)
    CHECK((completion_version IS NOT NULL)=(completion IS NOT NULL AND checkpoint_serial IS NOT NULL)),
    verified_bytes INTEGER
    CHECK((verified_bytes IS NULL)=(completion IS NULL))
    CHECK(verified_bytes>=0),
    wanted_bytes INTEGER
    CHECK((wanted_bytes IS NULL)=(completion IS NULL))
    CHECK(verified_bytes<=wanted_bytes)
    CHECK((completion='incomplete')=(verified_bytes<wanted_bytes)),
    UNIQUE (task_id, output_id)
) STRICT;
INSERT INTO tasks SELECT * FROM previous_tasks;
DROP TABLE temp.previous_tasks;

CREATE TABLE events (
    seq INTEGER PRIMARY KEY CHECK (seq > 0),
    task_id INTEGER NOT NULL REFERENCES tasks,
    revision INTEGER NOT NULL CHECK (revision > 0),
    control_version INTEGER NOT NULL CHECK (control_version BETWEEN 1 AND revision),
    kind TEXT NOT NULL CHECK (kind IN ('create','remove','dispatch','uncertain','bound',
                         'rejected','not_applied','quarantine','historical_writer','restore_hold',
                         'pause','resume','paused','resumed','restore_verified','released',
                         'select','selection_confirmed','selection_rejected','checkpoint','restart','retire','sharing_configured','sharing_enable','sharing_disable',
                         'recheck','replace_missing','rechecked')),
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

CREATE INDEX unstamped_events ON events(seq) WHERE recorded_at=0;
CREATE TRIGGER advance_retention AFTER DELETE ON events
BEGIN
    UPDATE event_cursor SET retained_after=max(retained_after,OLD.seq) WHERE singleton=1;
END;

CREATE TRIGGER guard_completion AFTER UPDATE OF
    checkpoint_serial,completion,completion_version,verified_bytes,wanted_bytes ON tasks
WHEN NEW.completion IS NOT NULL AND (
    ((NEW.checkpoint_serial IS NULL OR NEW.checkpoint_serial IS OLD.checkpoint_serial)
     AND (NEW.completion,NEW.verified_bytes,NEW.wanted_bytes)
         IS NOT (OLD.completion,OLD.verified_bytes,OLD.wanted_bytes))
    OR EXISTS (SELECT 1 FROM invalid_completions WHERE task_id=NEW.task_id))
BEGIN SELECT RAISE(ABORT,'invalid checkpoint completion'); END;

CREATE TRIGGER guard_completion_event AFTER INSERT ON events
WHEN EXISTS (SELECT 1 FROM conflicting_completions WHERE task_id=NEW.task_id)
BEGIN SELECT RAISE(ABORT,'inconsistent completion event'); END;

CREATE TRIGGER protect_completion_event BEFORE UPDATE OF completion,verified_bytes,wanted_bytes ON events
WHEN (NEW.completion,NEW.verified_bytes,NEW.wanted_bytes)
     IS NOT (OLD.completion,OLD.verified_bytes,OLD.wanted_bytes)
BEGIN SELECT RAISE(ABORT,'immutable completion event'); END;

-- Rebuilding events drops the guard created by 040 along with the
-- old table. Ready checkpoints still require a matching invalidation.
CREATE TRIGGER guard_rebuilt_invalidation_event AFTER INSERT ON events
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

-- A host key belongs to the creating principal, including after restore,
-- another execution or release. Keep the original choice on the operation.
CREATE TABLE host_tasks (
    task_id INTEGER PRIMARY KEY REFERENCES task_titles(task_id),
    operation_id INTEGER NOT NULL UNIQUE REFERENCES receipts(operation_id),
    principal_id INTEGER NOT NULL REFERENCES principals,
    host_task_id BLOB NOT NULL CHECK(length(host_task_id)=16),
    paused INTEGER NOT NULL CHECK(paused IN (0,1)),
    all_files INTEGER NOT NULL CHECK(all_files IN (0,1)),
    digest BLOB NOT NULL CHECK(length(digest)=32),
    UNIQUE(principal_id,host_task_id),
    FOREIGN KEY(operation_id,task_id,principal_id)
         REFERENCES operations(operation_id,task_id,principal_id),
    FOREIGN KEY(operation_id) REFERENCES selections(operation_id) DEFERRABLE INITIALLY DEFERRED
) STRICT;

CREATE TRIGGER guard_host_task BEFORE INSERT ON host_tasks
WHEN EXISTS (SELECT 1 FROM host_tasks WHERE task_id=NEW.task_id)
  OR EXISTS (SELECT 1 FROM host_tasks WHERE operation_id=NEW.operation_id)
  OR EXISTS (SELECT 1 FROM host_tasks WHERE principal_id=NEW.principal_id AND host_task_id=NEW.host_task_id)
  OR NOT EXISTS (
      SELECT 1 FROM operations p JOIN receipts r USING(operation_id,task_id,principal_id)
       JOIN tasks t USING(task_id) JOIN executions x USING(task_id)
       JOIN claims c USING(task_id,execution_id,output_id) JOIN outbox o USING(execution_id)
       JOIN task_titles n USING(task_id) JOIN task_metainfo m USING(task_id)
       JOIN store_meta h ON h.singleton=1 JOIN event_cursor w ON w.singleton=1
       WHERE p.kind='create' AND p.operation_id=NEW.operation_id AND p.task_id=NEW.task_id
         AND p.principal_id=NEW.principal_id AND r.profile_id=h.profile_id AND r.store_epoch=h.store_epoch
         AND t.revision=1 AND t.control_version=1 AND r.revision=1 AND r.control_version=1
         AND t.desired=CASE WHEN NEW.paused=1 THEN 'paused' ELSE 'run' END
         AND r.seq=t.updated_seq AND r.seq=w.high_water AND r.seq>w.retained_after
         AND x.active=1 AND x.generation=1 AND o.kind='create' AND o.state='ready'
         AND o.last_attempt IS NULL AND m.origin='admitted' AND m.envelope IS NOT NULL
         AND NOT EXISTS (SELECT 1 FROM content_layouts WHERE execution_id=x.execution_id)
         AND NOT EXISTS (SELECT 1 FROM events WHERE seq=r.seq))
BEGIN SELECT RAISE(ABORT,'invalid host task'); END;
CREATE TRIGGER protect_host_task BEFORE UPDATE ON host_tasks
BEGIN SELECT RAISE(ABORT,'immutable host task'); END;
CREATE TRIGGER retain_host_task BEFORE DELETE ON host_tasks
BEGIN SELECT RAISE(ABORT,'retained host task'); END;

-- A NULL operation still requires a handoff. Only the first choice of
-- the original execution can point to the create rather than a select.
DROP TRIGGER check_selection;
CREATE TRIGGER check_selection BEFORE INSERT ON selections
BEGIN
    SELECT RAISE(ABORT,'invalid selection version')
      WHERE NEW.selection_version != coalesce((SELECT selection_version+1 FROM selection_heads
            WHERE execution_id=NEW.execution_id AND (pending_version IS NULL OR EXISTS (
                SELECT 1 FROM replaceable_selections WHERE execution_id=NEW.execution_id))),1);
    SELECT RAISE(ABORT,'invalid selection operation') WHERE NEW.operation_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM operations p JOIN executions x USING(task_id)
         LEFT JOIN host_tasks h USING(task_id)
         WHERE x.execution_id=NEW.execution_id AND p.operation_id=NEW.operation_id AND
            CASE WHEN x.generation=1 AND NEW.selection_version=1 AND h.task_id IS NOT NULL
                 THEN p.kind='create' AND p.operation_id=h.operation_id
                 ELSE p.kind='select' END);
END;

CREATE TRIGGER guard_host_event BEFORE INSERT ON events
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
CREATE TRIGGER guard_event_choice BEFORE INSERT ON events
WHEN NEW.latest_selection_version=NEW.control_version AND NOT EXISTS (
    SELECT 1 FROM host_tasks WHERE task_id=NEW.task_id)
BEGIN SELECT RAISE(ABORT,'unearned selection version'); END;
CREATE TRIGGER guard_task_choice BEFORE UPDATE OF desired,control_version,completion_version ON tasks
WHEN ((NEW.control_version=1 AND NEW.desired='paused') OR NEW.completion_version=NEW.control_version)
 AND NOT EXISTS (SELECT 1 FROM host_tasks WHERE task_id=NEW.task_id)
BEGIN SELECT RAISE(ABORT,'unearned initial choice'); END;

-- One full envelope fits at a time. Supersede an abandoned internal
-- window before the next addition. A receipt makes its window permanent.
ALTER TABLE request_windows ADD COLUMN pending_add INTEGER NOT NULL DEFAULT 0 CHECK(pending_add IN (0,1));
CREATE UNIQUE INDEX pending_add_by_principal ON request_windows(principal_id) WHERE pending_add=1;
CREATE INDEX receipt_window ON receipts(window_id);
CREATE INDEX reservation_window ON identity_reservations(window_id);

-- WindowId::request_id joins the issuing history and the local serial.
-- A managed addition uses that same number as its output and request.
CREATE VIEW pending_add_requests AS
SELECT w.*, ((w.store_epoch << 32) | w.window_id) AS request_id
  FROM request_windows w WHERE w.pending_add=1;

CREATE TRIGGER guard_add_window BEFORE INSERT ON request_windows
WHEN EXISTS (SELECT 1 FROM request_windows WHERE window_id=NEW.window_id
              AND (pending_add=1 OR NEW.pending_add=1))
  OR (NEW.pending_add=1 AND (
      EXISTS (SELECT 1 FROM request_windows WHERE principal_id=NEW.principal_id AND pending_add=1)
      OR NOT EXISTS (SELECT 1 FROM principals p JOIN store_meta m ON m.singleton=1
                     WHERE p.principal_id=NEW.principal_id AND p.active=1
                       AND m.store_epoch=NEW.store_epoch)))
BEGIN SELECT RAISE(ABORT,'invalid pending add window'); END;

-- Never turn a public request window into an abandoned add. Its host
-- can still own several uncommitted reservations at the same time.
CREATE TRIGGER protect_add_window BEFORE UPDATE ON request_windows
WHEN (OLD.pending_add=1 OR NEW.pending_add=1) AND (
    OLD.pending_add!=1 OR NEW.pending_add!=0
    OR (OLD.window_id,OLD.principal_id,OLD.store_epoch,OLD.issued_at,OLD.expires_at)
        IS NOT (NEW.window_id,NEW.principal_id,NEW.store_epoch,NEW.issued_at,NEW.expires_at)
    OR NOT EXISTS (
        SELECT 1 FROM pending_add_requests w
          JOIN receipts r USING(window_id,principal_id,store_epoch,request_id,expires_at)
          JOIN operations o USING(operation_id,task_id,principal_id)
         WHERE w.window_id=OLD.window_id AND o.kind='create'))
BEGIN SELECT RAISE(ABORT,'invalid pending add transition'); END;

CREATE TRIGGER guard_add_reservation BEFORE INSERT ON identity_reservations
WHEN EXISTS (SELECT 1 FROM pending_add_requests w WHERE w.window_id=NEW.window_id AND
         (NEW.principal_id!=w.principal_id OR NEW.request_id!=w.request_id
          OR NEW.output_id IS NOT w.request_id OR NEW.expires_at!=w.expires_at
          OR (NEW.identity >> 32)!=w.store_epoch))
  OR EXISTS (SELECT 1 FROM identity_reservations r JOIN pending_add_requests w USING(window_id)
             WHERE r.window_id=NEW.window_id)
  OR EXISTS (SELECT 1 FROM identity_reservations r WHERE r.identity=NEW.identity
              AND EXISTS (SELECT 1 FROM pending_add_requests w
                           WHERE w.window_id IN (NEW.window_id,r.window_id)))
BEGIN SELECT RAISE(ABORT,'invalid add reservation'); END;

CREATE TRIGGER protect_add_reservation BEFORE UPDATE ON identity_reservations
WHEN EXISTS (SELECT 1 FROM pending_add_requests WHERE window_id IN (OLD.window_id,NEW.window_id))
BEGIN SELECT RAISE(ABORT,'immutable add reservation'); END;

CREATE TRIGGER finish_add_window AFTER INSERT ON receipts BEGIN
    UPDATE request_windows SET pending_add=0 WHERE window_id=NEW.window_id AND pending_add=1;
    SELECT RAISE(ABORT,'unfinished accepted window')
        WHERE EXISTS(SELECT 1 FROM request_windows WHERE window_id=NEW.window_id AND pending_add=1);
END;
