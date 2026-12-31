-- The original reservation follows the task across writer generations.
-- A verified directory entry may later have another name. Neither spelling
-- replaces the immutable execution/file/token mapping in payloads.
CREATE TABLE saved_files (
    task_id INTEGER NOT NULL,
    file_id INTEGER NOT NULL CHECK(file_id BETWEEN 1 AND 8192),
    file_token BLOB NOT NULL CHECK(length(file_token)=16 AND file_token!=zeroblob(16)),
    object_token BLOB NOT NULL CHECK(length(object_token)=16 AND object_token!=zeroblob(16)),
    parent_token BLOB NOT NULL CHECK(length(parent_token)=16 AND parent_token!=zeroblob(16)),
    path TEXT NOT NULL CHECK(length(CAST(path AS BLOB)) BETWEEN 1 AND 1024
        AND substr(path,1,1) NOT IN ('.','/') AND instr(path,'/.')=0
        AND instr(path,char(0))=0 AND instr(path,'//')=0 AND substr(path,-1)!='/'),
    inode BLOB NOT NULL CHECK(length(inode)=16 AND inode!=zeroblob(16)),
    digest BLOB NOT NULL CHECK(length(digest)=32),
    CHECK(parent_token NOT IN (file_token,object_token)),
    PRIMARY KEY(task_id,file_id),
    UNIQUE(task_id,file_token),
    UNIQUE(task_id,path),
    -- An absent member can have the same recycled native number as a
    -- newer object. Only the stamped token identifies a physical file.
    UNIQUE(task_id,object_token),
    FOREIGN KEY(task_id,file_id) REFERENCES task_file_names(task_id,file_id)
) STRICT;

-- Old executions still supply the original checkpoint during a handoff.
-- Suppress their location only after the *task* releases its claims.
CREATE VIEW payload_locations AS
SELECT p.execution_id,p.file_id,p.file_token,n.task_id,n.multi_file,s.file_id AS slot,
       s.path,s.inode,s.digest,s.object_token,s.parent_token
  FROM payloads p JOIN executions x USING(execution_id) JOIN tasks t USING(task_id)
  LEFT JOIN task_titles n ON n.task_id=x.task_id AND t.released=0
  LEFT JOIN saved_files s ON s.task_id=x.task_id AND s.file_token=p.file_token;

-- Match each unique key independently. INSERT OR REPLACE must not
-- displace a reservation, even when recursive triggers are disabled.
CREATE TRIGGER guard_saved_file BEFORE INSERT ON saved_files
WHEN EXISTS (SELECT 1 FROM saved_files WHERE task_id=NEW.task_id AND file_id=NEW.file_id)
  OR EXISTS (SELECT 1 FROM saved_files WHERE task_id=NEW.task_id AND file_token=NEW.file_token)
  OR NEW.object_token!=NEW.file_token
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

-- UPDATE is guarded after the voluntary recheck schema has been installed.
CREATE TRIGGER retain_saved_file BEFORE DELETE ON saved_files
WHEN NOT EXISTS (SELECT 1 FROM tasks WHERE task_id=OLD.task_id AND released=1)
BEGIN SELECT RAISE(ABORT,'file not released'); END;

-- A named proposal can outlive refusal only if it never reached a
-- writer. Neither a prior choice nor an earlier epoch can supply it.
-- Use the retained title as evidence after release erases the paths.
CREATE VIEW displaced_choices AS
SELECT h.execution_id,l.manifest_id,h.selection_version
  FROM selection_heads h JOIN content_layouts l USING(execution_id)
  JOIN executions x USING(execution_id) JOIN task_titles n USING(task_id)
  JOIN selection_rejections d USING(execution_id,selection_version)
 WHERE h.pending_version IS NULL AND h.confirmed_version IS NULL
   AND d.reason='pin_failed' AND d.control_id IS NULL
   AND NOT EXISTS (SELECT 1 FROM control_actions a
                    WHERE a.execution_id=h.execution_id AND a.kind='select'
                      AND a.selection_version=h.selection_version AND a.state!='unpublished');

-- Retirement still records no effective selection. A first dispatch
-- may inherit the refused version as a fresh, unverified version one.
-- An explicit command in the successor permanently replaces this default.
DROP VIEW execution_handoffs;
CREATE VIEW execution_handoffs AS
SELECT execution_id,origin,manifest_id,checkpoint_execution AS selection_execution,selection_version
  FROM restarts
UNION ALL
SELECT r.execution_id,r.origin,coalesce(r.manifest_id,d.manifest_id),
       coalesce(r.selection_execution,d.execution_id),coalesce(r.selection_version,d.selection_version)
  FROM retirements r LEFT JOIN selections d
    ON r.manifest_id IS NULL AND r.origin=r.layout_execution AND d.execution_id=r.origin
   AND d.selection_version=(SELECT selection_version FROM displaced_choices
                             WHERE execution_id=r.origin)
   AND NOT EXISTS (SELECT 1 FROM selections s WHERE s.execution_id=r.execution_id
                    AND s.selection_version=1 AND s.operation_id IS NOT NULL);
