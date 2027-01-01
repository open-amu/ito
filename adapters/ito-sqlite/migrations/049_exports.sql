-- One grant to publish a verified staging object. No path, live pin or
-- source spelling is needed to inspect the result after task release.
-- Keep an independent high water mark so losing a whole row cannot make
-- its destination available for a second grant.
CREATE TABLE export_counts (
    task_id INTEGER PRIMARY KEY REFERENCES task_titles,
    accepted INTEGER NOT NULL CHECK(accepted BETWEEN 1 AND 4096)
) STRICT;

CREATE TABLE exports (
    task_id INTEGER NOT NULL REFERENCES export_counts DEFERRABLE INITIALLY DEFERRED,
    destination BLOB NOT NULL CHECK(length(destination)=32),
    parent BLOB NOT NULL CHECK(length(parent)=32),
    store_epoch INTEGER NOT NULL REFERENCES store_epochs,
    control_version INTEGER NOT NULL CHECK(control_version>0),
    execution_id INTEGER NOT NULL,
    selection_version INTEGER NOT NULL CHECK(selection_version BETWEEN 1 AND control_version),
    file_id BLOB NOT NULL CHECK(length(file_id)=8 AND file_id!=zeroblob(8)),
    source_token BLOB NOT NULL CHECK(length(source_token)=16 AND source_token!=zeroblob(16)),
    token BLOB NOT NULL UNIQUE CHECK(length(token)=16 AND token!=zeroblob(16) AND token!=source_token),
    inode BLOB NOT NULL CHECK(length(inode)=16 AND inode!=zeroblob(16)),
    bytes INTEGER NOT NULL CHECK(bytes>=0),
    digest BLOB NOT NULL CHECK(length(digest)=32),
    phase TEXT NOT NULL CHECK(phase IN ('prepared','publishing','published')),
    checksum BLOB NOT NULL CHECK(length(checksum)=32),
    PRIMARY KEY(task_id,destination),
    FOREIGN KEY(execution_id,task_id) REFERENCES executions(execution_id,task_id),
    FOREIGN KEY(execution_id,selection_version,file_id)
        REFERENCES selection_members(execution_id,selection_version,file_id)
) STRICT;

-- Validate every retained copy on open with one layout in memory at a time.
CREATE INDEX exports_by_execution ON exports(execution_id);

-- A parked successor reads its predecessor's selection under the active
-- successor's own physical claims. A new writer can subsequently present
-- the same file, but cannot replace the original source coordinates.
CREATE VIEW export_members AS
SELECT t.task_id,t.control_version,b.store_epoch,m.execution_id,m.selection_version,
       p.file_id,s.object_token AS source_token,n.bytes
  FROM tasks t JOIN executions x USING(task_id) JOIN claims c USING(task_id,execution_id)
  JOIN payloads p USING(execution_id) JOIN payload_claims pc USING(execution_id,file_token)
  JOIN saved_files s ON s.task_id=t.task_id AND s.file_token=p.file_token
  JOIN task_file_names n ON n.task_id=t.task_id AND n.file_id=s.file_id
  LEFT JOIN selection_heads h ON h.execution_id=x.execution_id
  LEFT JOIN retirements r ON r.execution_id=x.execution_id
  JOIN selection_members m ON m.execution_id=coalesce(h.execution_id,r.selection_execution)
   AND m.selection_version=CASE WHEN h.execution_id IS NULL THEN r.selection_version
                                ELSE h.confirmed_version END
   AND m.file_id=p.file_id
  JOIN store_meta a ON a.singleton=1 JOIN recovery_barrier b ON b.store_epoch=a.store_epoch
 WHERE t.released=0 AND t.desired!='removed' AND t.frozen_after_restore=0 AND x.active=1
   AND b.verified=1 AND hex(p.file_id)=printf('%016X',s.file_id);

CREATE TRIGGER guard_export BEFORE INSERT ON exports
WHEN NEW.phase!='prepared'
  OR EXISTS (SELECT 1 FROM exports WHERE task_id=NEW.task_id AND destination=NEW.destination)
  OR EXISTS (SELECT 1 FROM exports WHERE token=NEW.token)
  OR EXISTS (SELECT 1 FROM export_counts WHERE task_id=NEW.task_id AND accepted>=4096)
  OR NOT EXISTS (
      SELECT 1 FROM export_members
       WHERE task_id=NEW.task_id AND control_version=NEW.control_version AND store_epoch=NEW.store_epoch
         AND execution_id=NEW.execution_id AND selection_version=NEW.selection_version
         AND file_id=NEW.file_id AND source_token=NEW.source_token AND bytes=NEW.bytes)
BEGIN SELECT RAISE(ABORT,'invalid export'); END;

CREATE TRIGGER protect_export BEFORE UPDATE ON exports
WHEN NEW.task_id!=OLD.task_id OR NEW.destination!=OLD.destination OR NEW.parent!=OLD.parent
  OR NEW.store_epoch!=OLD.store_epoch OR NEW.control_version!=OLD.control_version
  OR NEW.execution_id!=OLD.execution_id OR NEW.selection_version!=OLD.selection_version
  OR NEW.file_id!=OLD.file_id OR NEW.source_token!=OLD.source_token OR NEW.token!=OLD.token
  OR NEW.inode!=OLD.inode OR NEW.bytes!=OLD.bytes OR NEW.digest!=OLD.digest
  OR NEW.checksum=OLD.checksum
  OR NOT EXISTS (SELECT 1 FROM store_meta JOIN recovery_barrier USING(store_epoch)
                  WHERE store_epoch=NEW.store_epoch AND verified=1)
  OR NOT (
      (OLD.phase='prepared' AND NEW.phase='publishing' AND EXISTS (
         SELECT 1 FROM export_members WHERE task_id=NEW.task_id AND control_version=NEW.control_version
           AND file_id=NEW.file_id AND source_token=NEW.source_token AND bytes=NEW.bytes))
      OR (OLD.phase='publishing' AND NEW.phase='published'))
BEGIN SELECT RAISE(ABORT,'invalid export transition'); END;

CREATE TRIGGER retain_export BEFORE DELETE ON exports
BEGIN SELECT RAISE(ABORT,'immutable export'); END;

CREATE TRIGGER count_export AFTER INSERT ON exports
BEGIN
    UPDATE export_counts SET accepted=accepted+1 WHERE task_id=NEW.task_id;
    INSERT INTO export_counts SELECT NEW.task_id,1
      WHERE NOT EXISTS (SELECT 1 FROM export_counts WHERE task_id=NEW.task_id);
END;

CREATE TRIGGER guard_export_count BEFORE INSERT ON export_counts
WHEN NEW.accepted!=1 OR EXISTS (SELECT 1 FROM export_counts WHERE task_id=NEW.task_id)
  OR (SELECT count(*) FROM exports WHERE task_id=NEW.task_id)!=1
BEGIN SELECT RAISE(ABORT,'invalid first export'); END;

CREATE TRIGGER protect_export_count BEFORE UPDATE ON export_counts
WHEN NEW.task_id!=OLD.task_id OR NEW.accepted!=OLD.accepted+1
  OR NEW.accepted!=(SELECT count(*) FROM exports WHERE task_id=NEW.task_id)
BEGIN SELECT RAISE(ABORT,'invalid export count'); END;

CREATE TRIGGER retain_export_count BEFORE DELETE ON export_counts
BEGIN SELECT RAISE(ABORT,'immutable export count'); END;
