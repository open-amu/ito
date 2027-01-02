-- The first v17 upgrade creates these tables empty. A reservation has
-- a permanent logical token and name even before its first physical write.
-- No existing inode may be cleared or confirmed a second time.

DROP TABLE task_titles;
CREATE TABLE task_titles (
    task_id INTEGER PRIMARY KEY REFERENCES task_metainfo,
    title TEXT NOT NULL CHECK(length(CAST(title AS BLOB)) BETWEEN 1 AND 255
        AND substr(title,1,1)!='.' AND instr(title,'/')=0 AND instr(title,char(0))=0),
    title_digest BLOB NOT NULL CHECK(length(title_digest)=32),
    file_digest BLOB NOT NULL CHECK(length(file_digest)=32),
    multi_file INTEGER NOT NULL CHECK(multi_file IN (0,1)),
    file_count INTEGER NOT NULL CHECK(file_count>0),
    CHECK(multi_file=1 OR file_count=1)
) STRICT;
CREATE TRIGGER guard_counted_title BEFORE INSERT ON task_titles
WHEN EXISTS (SELECT 1 FROM task_titles WHERE task_id=NEW.task_id)
  OR NEW.file_count!=(SELECT count(*) FROM task_file_names WHERE task_id=NEW.task_id)
  OR (NEW.multi_file=0 AND NOT EXISTS (
       SELECT 1 FROM task_file_names WHERE task_id=NEW.task_id AND path=NEW.title))
  OR NOT EXISTS (SELECT 1 FROM task_metainfo m JOIN tasks t USING(task_id)
                 WHERE m.task_id=NEW.task_id AND m.origin='admitted'
                   AND m.envelope IS NOT NULL AND t.released=0)
BEGIN SELECT RAISE(ABORT,'invalid task title'); END;
CREATE TRIGGER protect_counted_title BEFORE UPDATE ON task_titles
BEGIN SELECT RAISE(ABORT,'immutable title'); END;
CREATE TRIGGER retain_counted_title BEFORE DELETE ON task_titles
BEGIN SELECT RAISE(ABORT,'retained title'); END;

DROP TABLE task_file_names;
CREATE TABLE task_file_names (
    -- Write files first. The final header closes the list to further inserts.
    task_id INTEGER NOT NULL REFERENCES task_titles DEFERRABLE INITIALLY DEFERRED,
    file_id INTEGER NOT NULL CHECK(file_id>0),
    path TEXT NOT NULL CHECK(length(CAST(path AS BLOB)) BETWEEN 1 AND 1024
        AND substr(path,1,1) NOT IN ('.','/') AND instr(path,'/.')=0
        AND instr(path,char(0))=0 AND instr(path,'//')=0 AND substr(path,-1)!='/'),
    bytes INTEGER NOT NULL CHECK(bytes>=0),
    PRIMARY KEY(task_id,file_id),
    UNIQUE(task_id,path)
) STRICT;
CREATE TRIGGER guard_member_name BEFORE INSERT ON task_file_names
WHEN EXISTS (SELECT 1 FROM task_titles WHERE task_id=NEW.task_id)
  OR EXISTS (SELECT 1 FROM task_file_names WHERE task_id=NEW.task_id AND file_id=NEW.file_id)
  OR EXISTS (SELECT 1 FROM task_file_names WHERE task_id=NEW.task_id AND path=NEW.path)
BEGIN SELECT RAISE(ABORT,'invalid file name'); END;
CREATE TRIGGER protect_member_name BEFORE UPDATE ON task_file_names
BEGIN SELECT RAISE(ABORT,'immutable file name'); END;
CREATE TRIGGER retain_member_name BEFORE DELETE ON task_file_names
WHEN NOT EXISTS (SELECT 1 FROM tasks WHERE task_id=OLD.task_id AND released=1)
BEGIN SELECT RAISE(ABORT,'file not released'); END;

DROP TABLE saved_files;
CREATE TABLE saved_files (
    task_id INTEGER NOT NULL,
    file_id INTEGER NOT NULL CHECK(file_id>0),
    file_token BLOB NOT NULL CHECK(length(file_token)=16 AND file_token!=zeroblob(16)),
    object_token BLOB NOT NULL CHECK(length(object_token)=16 AND object_token!=zeroblob(16)),
    parent_token BLOB NOT NULL CHECK(length(parent_token)=16 AND parent_token!=zeroblob(16)),
    path TEXT NOT NULL CHECK(length(CAST(path AS BLOB)) BETWEEN 1 AND 1024
        AND substr(path,1,1) NOT IN ('.','/') AND instr(path,'/.')=0
        AND instr(path,char(0))=0 AND instr(path,'//')=0 AND substr(path,-1)!='/'),
    inode BLOB CHECK(length(inode)=16 AND inode!=zeroblob(16)),
    digest BLOB NOT NULL CHECK(length(digest)=32),
    CHECK(inode IS NOT NULL OR object_token=file_token),
    CHECK(parent_token NOT IN (file_token,object_token)),
    PRIMARY KEY(task_id,file_id),
    UNIQUE(task_id,file_token),
    UNIQUE(task_id,path),
    -- An absent member can have the same recycled native number as a
    -- newer object. Only the stamped token identifies a physical file.
    UNIQUE(task_id,object_token),
    FOREIGN KEY(task_id,file_id) REFERENCES task_file_names(task_id,file_id)
) STRICT;
CREATE TRIGGER guard_reserved_file BEFORE INSERT ON saved_files
WHEN EXISTS (SELECT 1 FROM saved_files WHERE task_id=NEW.task_id AND file_id=NEW.file_id)
  OR EXISTS (SELECT 1 FROM saved_files WHERE task_id=NEW.task_id AND file_token=NEW.file_token)
  OR NEW.object_token!=NEW.file_token
  OR (NEW.inode IS NULL AND NOT EXISTS (
        SELECT 1 FROM task_file_names
         WHERE task_id=NEW.task_id AND file_id=NEW.file_id AND bytes>0))
  OR EXISTS (SELECT 1 FROM saved_files WHERE task_id=NEW.task_id AND object_token=NEW.object_token)
  OR EXISTS (SELECT 1 FROM saved_files WHERE task_id=NEW.task_id AND path=NEW.path)
  OR NOT EXISTS (
      SELECT 1 FROM tasks t JOIN task_titles n USING(task_id)
        JOIN executions x USING(task_id) JOIN file_manifests f USING(execution_id)
        JOIN payloads p USING(execution_id)
        JOIN payload_claims c USING(execution_id,file_token)
       WHERE t.task_id=NEW.task_id AND x.active=1 AND t.released=0
         AND n.multi_file=(instr(NEW.path,'/')>0) AND n.multi_file=(NEW.parent_token!=f.root_token)
         AND p.file_token=NEW.file_token AND hex(p.file_id)=printf('%016X',NEW.file_id))
  OR substr(NEW.path,1,instr(NEW.path,'/'))!=(
      SELECT substr(path,1,instr(path,'/')) FROM saved_files
       WHERE task_id=NEW.task_id ORDER BY file_id LIMIT 1)
BEGIN SELECT RAISE(ABORT,'invalid saved file'); END;
CREATE TRIGGER retain_reserved_file BEFORE DELETE ON saved_files
WHEN NOT EXISTS (SELECT 1 FROM tasks WHERE task_id=OLD.task_id AND released=1)
BEGIN SELECT RAISE(ABORT,'file not released'); END;
CREATE TRIGGER protect_bound_file BEFORE UPDATE ON saved_files
WHEN OLD.inode IS NOT NULL AND (NEW.inode IS NULL
  OR NEW.task_id!=OLD.task_id OR NEW.file_id!=OLD.file_id OR NEW.file_token!=OLD.file_token
  OR NEW.parent_token!=OLD.parent_token
  OR NEW.object_token IN (OLD.object_token,OLD.file_token) OR NEW.digest=OLD.digest
  OR substr(NEW.path,1,instr(NEW.path,'/'))!=substr(OLD.path,1,instr(OLD.path,'/'))
  -- Use the three unique keys directly, including on an unchanged spelling.
  OR EXISTS (SELECT 1 FROM saved_files
              WHERE task_id=NEW.task_id AND path=NEW.path AND file_id!=OLD.file_id)
  OR EXISTS (SELECT 1 FROM saved_files
              WHERE task_id=NEW.task_id AND file_token=NEW.object_token AND file_id!=OLD.file_id)
  OR EXISTS (SELECT 1 FROM saved_files
              WHERE task_id=NEW.task_id AND object_token=NEW.object_token AND file_id!=OLD.file_id)
  OR NOT EXISTS (
      SELECT 1 FROM tasks t JOIN executions x USING(task_id)
        JOIN claims c USING(task_id,execution_id)
        JOIN recheck_requests r ON r.task_id=t.task_id AND r.control_version=t.control_version
        JOIN store_meta s ON s.singleton=1
        JOIN recovery_barrier b ON b.store_epoch=s.store_epoch
        JOIN payloads p ON p.execution_id=x.execution_id
        JOIN payload_claims pc ON pc.execution_id=x.execution_id AND pc.file_token=p.file_token
        JOIN outbox o ON o.execution_id=x.execution_id
        LEFT JOIN selection_heads l ON l.execution_id=x.execution_id
        LEFT JOIN execution_handoffs h ON h.execution_id=x.execution_id
        JOIN selection_members m
          ON m.execution_id=coalesce(l.execution_id,h.selection_execution)
         AND m.selection_version=CASE WHEN l.execution_id IS NULL THEN h.selection_version
                                     ELSE l.pending_version END
         AND m.file_id=p.file_id
       WHERE t.task_id=NEW.task_id AND x.active=1 AND t.released=0
         AND t.desired!='removed' AND t.frozen_after_restore=0 AND t.recheck='queued'
         AND r.finished_seq IS NULL AND b.verified=1
         AND o.kind='create' AND o.state='ready' AND o.last_attempt IS NULL
         AND NOT EXISTS (SELECT 1 FROM attempts a WHERE a.execution_id=x.execution_id)
         AND NOT EXISTS (SELECT 1 FROM bindings b WHERE b.execution_id=x.execution_id)
         AND p.file_token=NEW.file_token AND hex(p.file_id)=printf('%016X',NEW.file_id)))
BEGIN SELECT RAISE(ABORT,'invalid saved file replacement'); END;
CREATE INDEX claimed_saved_objects ON saved_files(object_token);

CREATE TRIGGER confirm_saved_file BEFORE UPDATE ON saved_files
WHEN OLD.inode IS NULL AND (
     NEW.inode IS NULL OR NEW.digest=OLD.digest
  OR NEW.task_id!=OLD.task_id OR NEW.file_id!=OLD.file_id OR NEW.file_token!=OLD.file_token
  OR NEW.path!=OLD.path OR NEW.parent_token!=OLD.parent_token OR NEW.object_token!=OLD.object_token
  OR NOT EXISTS (
      SELECT 1 FROM tasks t JOIN executions x USING(task_id)
        JOIN claims c USING(task_id,execution_id,output_id)
        JOIN store_meta s ON s.singleton=1
        JOIN recovery_barrier b ON b.store_epoch=s.store_epoch
        JOIN payloads p ON p.execution_id=x.execution_id
        JOIN payload_claims pc ON pc.execution_id=x.execution_id AND pc.file_token=p.file_token
       WHERE t.task_id=OLD.task_id AND x.active=1 AND t.released=0
         AND t.desired!='removed' AND t.frozen_after_restore=0 AND b.verified=1
         AND p.file_token=OLD.file_token AND hex(p.file_id)=printf('%016X',OLD.file_id)))
BEGIN SELECT RAISE(ABORT,'invalid first file identity'); END;
