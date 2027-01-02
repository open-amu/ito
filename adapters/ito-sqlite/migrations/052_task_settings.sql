-- One place per unreleased task. Replacing a writer swaps claims without
-- changing task identity. Holes left by release do not change ordering.
CREATE TABLE task_queue (
    task_id INTEGER PRIMARY KEY REFERENCES tasks,
    place INTEGER NOT NULL CHECK(place>0),
    moving INTEGER NOT NULL DEFAULT 0 CHECK(moving IN (0,1)),
    UNIQUE(moving,place)
) STRICT;
INSERT INTO task_queue(task_id,place)
    -- Reservation numbers can be committed out of order. Older rows
    -- without an acceptance record predate those with one.
    SELECT t.task_id,row_number() OVER(ORDER BY o.operation_id,t.task_id)
    FROM tasks t LEFT JOIN operations o ON o.task_id=t.task_id AND o.kind='create'
    WHERE t.released=0;
CREATE TRIGGER enqueue_task AFTER INSERT ON tasks WHEN NEW.released=0
BEGIN
    INSERT INTO task_queue(task_id,place)
      SELECT NEW.task_id,coalesce(max(place),0)+1 FROM task_queue WHERE moving=0;
END;
CREATE TRIGGER dequeue_task AFTER UPDATE OF released ON tasks
WHEN OLD.released=0 AND NEW.released=1
BEGIN
    DELETE FROM task_queue WHERE task_id=NEW.task_id;
END;

-- Edits share the control counter and immutable receipt. A sharing
-- command additionally owns a stop observation in sharing_intents.
CREATE TABLE task_edits (
    task_id INTEGER NOT NULL REFERENCES tasks,
    control_version INTEGER NOT NULL CHECK(control_version>1),
    operation_id INTEGER NOT NULL UNIQUE REFERENCES operations,
    kind TEXT NOT NULL CHECK(kind IN ('queue','limits','files','trackers')),
    operand BLOB NOT NULL CHECK(
        (kind='queue' AND length(operand)=9 AND (
            operand=zeroblob(9) OR operand=X'010000000000000000'
            OR (substr(operand,1,1)=X'02' AND substr(operand,2)>zeroblob(8)
                AND substr(operand,2,1)<X'80')))
        OR (kind='limits' AND length(operand)=12 AND
            substr(operand,1,1)<X'80' AND substr(operand,5,1)<X'80' AND substr(operand,9,1)<X'80')
        OR (kind='trackers' AND length(operand)=34 AND
            (operand=zeroblob(34) OR substr(operand,1,2) BETWEEN X'0001' AND X'0080'))
        OR (kind='files' AND length(operand)=56 AND
            substr(operand,1,8)>zeroblob(8) AND substr(operand,1,1)<X'80' AND
            substr(operand,9,8)>zeroblob(8) AND substr(operand,9,1)<X'80' AND
            substr(operand,17,8)>zeroblob(8) AND substr(operand,17,1)<X'80')),
    digest BLOB NOT NULL CHECK(length(digest)=32),
    PRIMARY KEY(task_id,control_version)
) STRICT;

CREATE INDEX prior_setting ON task_edits(task_id,kind,control_version);
CREATE INDEX last_move ON task_edits(operation_id) WHERE kind='queue';
CREATE INDEX last_choice ON operations(task_id,operation_id) WHERE kind='select';

CREATE VIEW task_edit_records AS
SELECT i.*,r.profile_id,r.principal_id,r.store_epoch,r.window_id,r.request_id,r.revision,r.seq
FROM task_edits i LEFT JOIN receipts r USING(operation_id,task_id,control_version);

CREATE TRIGGER guard_task_edit BEFORE INSERT ON task_edits
WHEN EXISTS (SELECT 1 FROM task_edits WHERE task_id=NEW.task_id AND control_version=NEW.control_version)
  OR EXISTS (SELECT 1 FROM task_edits WHERE operation_id=NEW.operation_id)
  OR NOT EXISTS (
    SELECT 1 FROM operations o JOIN receipts r USING(operation_id,task_id,principal_id)
    JOIN tasks t USING(task_id,control_version) JOIN claims c USING(task_id,output_id)
    JOIN operations p ON p.task_id=o.task_id AND p.kind='create' AND p.principal_id=o.principal_id
    JOIN store_meta m ON m.profile_id=r.profile_id AND m.store_epoch=r.store_epoch
    JOIN event_cursor w ON w.singleton=1
    WHERE o.operation_id=NEW.operation_id AND o.task_id=NEW.task_id AND r.control_version=NEW.control_version
      AND t.desired!='removed' AND t.released=0 AND t.recheck='idle'
      AND r.revision=t.revision AND r.seq=t.updated_seq AND r.seq=w.high_water
      AND r.seq>w.retained_after AND NOT EXISTS (SELECT 1 FROM events WHERE seq=r.seq)
      AND o.kind='configure_task'
      AND hex(r.fingerprint)=printf('09%016X%016X',r.task_id,r.control_version-1))
BEGIN SELECT RAISE(ABORT,'invalid task edit'); END;

CREATE TRIGGER protect_task_edit BEFORE UPDATE ON task_edits
BEGIN SELECT RAISE(ABORT,'immutable task edit'); END;
CREATE TRIGGER retain_task_edit BEFORE DELETE ON task_edits
BEGIN SELECT RAISE(ABORT,'retained task edit'); END;
CREATE TRIGGER guard_task_edit_event BEFORE INSERT ON events
WHEN NEW.kind='configure_task' AND NOT EXISTS (
    SELECT 1 FROM task_edits i JOIN receipts r USING(operation_id,task_id,control_version)
     WHERE i.task_id=NEW.task_id AND i.control_version=NEW.control_version
       AND r.revision=NEW.revision AND r.seq=NEW.seq)
BEGIN SELECT RAISE(ABORT,'missing task edit'); END;
