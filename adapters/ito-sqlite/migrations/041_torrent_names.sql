-- Independently assembled hosts may admit an envelope without names.
-- The managed host records both tables with the first receipt. Slot
-- numbers can skip padding, so count payloads independently.
CREATE TABLE task_titles (
    task_id INTEGER PRIMARY KEY REFERENCES task_metainfo,
    title TEXT NOT NULL CHECK(length(CAST(title AS BLOB)) BETWEEN 1 AND 255
        AND substr(title,1,1)!='.' AND instr(title,'/')=0 AND instr(title,char(0))=0),
    title_digest BLOB NOT NULL CHECK(length(title_digest)=32),
    file_digest BLOB NOT NULL CHECK(length(file_digest)=32),
    multi_file INTEGER NOT NULL CHECK(multi_file IN (0,1)),
    file_count INTEGER NOT NULL CHECK(file_count BETWEEN 1 AND 8192),
    CHECK(multi_file=1 OR file_count=1)
) STRICT;

CREATE TABLE task_file_names (
    -- Write files first. The final header closes the list to further inserts.
    task_id INTEGER NOT NULL REFERENCES task_titles DEFERRABLE INITIALLY DEFERRED,
    file_id INTEGER NOT NULL CHECK(file_id BETWEEN 1 AND 8192),
    path TEXT NOT NULL CHECK(length(CAST(path AS BLOB)) BETWEEN 1 AND 1024
        AND substr(path,1,1) NOT IN ('.','/') AND instr(path,'/.')=0
        AND instr(path,char(0))=0 AND instr(path,'//')=0 AND substr(path,-1)!='/'),
    bytes INTEGER NOT NULL CHECK(bytes>=0),
    PRIMARY KEY(task_id,file_id),
    UNIQUE(task_id,path)
) STRICT;

CREATE TRIGGER guard_task_title BEFORE INSERT ON task_titles
WHEN EXISTS (SELECT 1 FROM task_titles WHERE task_id=NEW.task_id)
  OR NEW.file_count!=(SELECT count(*) FROM task_file_names WHERE task_id=NEW.task_id)
  OR (NEW.multi_file=0 AND NOT EXISTS (
       SELECT 1 FROM task_file_names WHERE task_id=NEW.task_id AND path=NEW.title))
  OR NOT EXISTS (SELECT 1 FROM task_metainfo m JOIN tasks t USING(task_id)
                 WHERE m.task_id=NEW.task_id AND m.origin='admitted'
                   AND m.envelope IS NOT NULL AND t.released=0)
BEGIN SELECT RAISE(ABORT,'invalid task title'); END;

CREATE TRIGGER protect_task_title BEFORE UPDATE ON task_titles
BEGIN SELECT RAISE(ABORT,'immutable title'); END;
CREATE TRIGGER retain_task_title BEFORE DELETE ON task_titles
BEGIN SELECT RAISE(ABORT,'retained title'); END;

CREATE TRIGGER guard_file_name BEFORE INSERT ON task_file_names
WHEN EXISTS (SELECT 1 FROM task_titles WHERE task_id=NEW.task_id)
  OR EXISTS (SELECT 1 FROM task_file_names WHERE task_id=NEW.task_id AND file_id=NEW.file_id)
  OR EXISTS (SELECT 1 FROM task_file_names WHERE task_id=NEW.task_id AND path=NEW.path)
BEGIN SELECT RAISE(ABORT,'invalid file name'); END;

CREATE TRIGGER protect_file_name BEFORE UPDATE ON task_file_names
BEGIN SELECT RAISE(ABORT,'immutable file name'); END;
CREATE TRIGGER retain_file_name BEFORE DELETE ON task_file_names
WHEN NOT EXISTS (SELECT 1 FROM tasks WHERE task_id=OLD.task_id AND released=1)
BEGIN SELECT RAISE(ABORT,'file not released'); END;
