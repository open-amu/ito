-- The retained command is the batch header, including a zero count.
-- Only the latest live replacement owns ciphertext. The creation batch
-- remains independent so the original add can still be replayed.
CREATE TABLE tracker_sources (
    task_id INTEGER NOT NULL,
    control_version INTEGER NOT NULL,
    ordinal INTEGER NOT NULL CHECK(ordinal BETWEEN 1 AND 128),
    kind TEXT NOT NULL CHECK(kind IN ('tracker','web_seed','http_seed','explicit_peer')),
    tier INTEGER NOT NULL CHECK(tier BETWEEN 0 AND 127 AND (tier=0 OR kind='tracker')),
    digest BLOB NOT NULL CHECK(length(digest)=32),
    ciphertext BLOB NOT NULL CHECK(length(ciphertext) BETWEEN 1 AND 4352),
    PRIMARY KEY(task_id,ordinal),
    FOREIGN KEY(task_id,control_version) REFERENCES task_edits
) STRICT, WITHOUT ROWID;

CREATE INDEX sealed_tracker_edits ON task_edits(operation_id)
    WHERE kind='trackers' AND operand!=zeroblob(34);

-- Restrict changes to the gap between receipt and event. A later
-- compaction of events must never reopen the installation window.
CREATE VIEW pending_tracker_edits AS
SELECT e.task_id,e.control_version,e.operand,e.operation_id
  FROM task_edit_records e JOIN tasks t USING(task_id,control_version)
  JOIN task_metainfo m USING(task_id) JOIN event_cursor w ON w.singleton=1
 WHERE e.kind='trackers' AND m.origin='admitted' AND m.envelope IS NOT NULL
   AND t.released=0 AND t.desired!='removed' AND t.updated_seq=e.seq
   AND e.revision=t.revision AND w.high_water=e.seq AND e.seq>w.retained_after
   AND NOT EXISTS (SELECT 1 FROM events WHERE seq=e.seq);

CREATE TRIGGER guard_tracker_source BEFORE INSERT ON tracker_sources
WHEN EXISTS (SELECT 1 FROM tracker_sources
              WHERE task_id=NEW.task_id AND ordinal=NEW.ordinal)
  OR NOT EXISTS (
      SELECT 1 FROM pending_tracker_edits e
       WHERE e.task_id=NEW.task_id AND e.control_version=NEW.control_version
         AND printf('%04X',NEW.ordinal)<=hex(substr(e.operand,1,2))
         AND NEW.ordinal=1+(SELECT count(*) FROM tracker_sources WHERE task_id=NEW.task_id))
BEGIN SELECT RAISE(ABORT,'invalid tracker attachment'); END;

CREATE TRIGGER protect_tracker_source BEFORE UPDATE ON tracker_sources
BEGIN SELECT RAISE(ABORT,'immutable tracker attachment'); END;

CREATE TRIGGER retain_tracker_source BEFORE DELETE ON tracker_sources
WHEN NOT EXISTS (SELECT 1 FROM tasks WHERE task_id=OLD.task_id AND released=1)
 AND NOT EXISTS (SELECT 1 FROM pending_tracker_edits
                  WHERE task_id=OLD.task_id AND control_version>OLD.control_version)
BEGIN SELECT RAISE(ABORT,'active tracker attachment'); END;

-- Include edits with missing receipt or owner data. A missing row must
-- never make the creation credentials visible in place of the latest edit.
CREATE VIEW tracker_source_inventory AS
SELECT e.*,t.source_id,t.released AS retired,
       (e.profile_id=m.profile_id AND e.control_version<=t.control_version
        AND e.revision<=t.revision AND e.seq<=t.updated_seq
        AND EXISTS (SELECT 1 FROM task_metainfo i
                     WHERE i.task_id=e.task_id AND i.origin='admitted')
        AND EXISTS (SELECT 1 FROM operations o JOIN operations c USING(task_id,principal_id)
                     WHERE o.operation_id=e.operation_id AND o.task_id=e.task_id
                       AND o.principal_id=e.principal_id AND o.kind='configure_task' AND c.kind='create')
        AND NOT EXISTS (SELECT 1 FROM tracker_sources s WHERE s.task_id=e.task_id
                         AND (s.control_version!=e.control_version OR t.released=1))
        AND (t.released=1 OR (
          hex(substr(e.operand,1,2))=printf('%04X',(SELECT count(*) FROM tracker_sources
                                                   WHERE task_id=e.task_id))
          AND hex(substr(e.operand,1,2))=printf('%04X',(SELECT max(ordinal) FROM tracker_sources
                                                       WHERE task_id=e.task_id))
        ))) AS complete
  FROM task_edit_records e LEFT JOIN tasks t USING(task_id)
  LEFT JOIN store_meta m ON m.singleton=1
 WHERE e.kind='trackers' AND e.control_version=(
       SELECT max(control_version) FROM task_edits WHERE task_id=e.task_id AND kind='trackers');

CREATE TRIGGER guard_tracker_event BEFORE INSERT ON events
WHEN NEW.kind='configure_task'
 AND EXISTS (SELECT 1 FROM task_edits WHERE task_id=NEW.task_id
              AND control_version=NEW.control_version AND kind='trackers')
 AND NOT EXISTS (SELECT 1 FROM tracker_source_inventory WHERE task_id=NEW.task_id
                  AND control_version=NEW.control_version AND complete=1)
BEGIN SELECT RAISE(ABORT,'incomplete tracker attachment'); END;
