-- Each managed task has exactly one admission record, including magnets
-- without metainfo. The envelope is last so ordinary identity lookups and
-- replay only need the small fixed-width fields.
CREATE TABLE task_metainfo (
    task_id INTEGER PRIMARY KEY REFERENCES tasks,
    origin TEXT NOT NULL CHECK(origin IN ('legacy','absent','admitted','supplied')),
    v1 BLOB CHECK(length(v1)=20),
    v2 BLOB CHECK(length(v2)=32),
    digest BLOB CHECK(length(digest)=32),
    envelope BLOB CHECK(length(envelope) BETWEEN 1 AND 4194304),
    CHECK((origin IN ('admitted','supplied'))=(digest IS NOT NULL)),
    CHECK((digest IS NOT NULL)=(v1 IS NOT NULL OR v2 IS NOT NULL)),
    CHECK(envelope IS NULL OR digest IS NOT NULL)
) STRICT;

-- An inherited file group has one row across all its executions. A legacy
-- layout or source ID cannot establish an info-hash.
INSERT INTO task_metainfo(task_id,origin)
SELECT task_id,'legacy' FROM executions JOIN file_manifests USING(execution_id)
 WHERE active=1;

CREATE TRIGGER guard_metainfo BEFORE INSERT ON task_metainfo
WHEN NEW.origin NOT IN ('absent','admitted')
  OR (NEW.envelope IS NULL)!=(NEW.origin='absent')
  OR EXISTS (SELECT 1 FROM task_metainfo WHERE task_id=NEW.task_id)
  OR NOT EXISTS (
    SELECT 1 FROM executions JOIN file_manifests USING(execution_id)
      JOIN claims USING(execution_id,task_id)
     WHERE task_id=NEW.task_id AND active=1 AND generation=1)
BEGIN SELECT RAISE(ABORT,'invalid metainfo admission'); END;

-- A supplement never rewrites the original request. Retirement may drop
-- the bytes only once and only after the task has given up its claim.
CREATE TRIGGER protect_metainfo_update BEFORE UPDATE ON task_metainfo
WHEN NEW.task_id!=OLD.task_id OR NOT (
    (OLD.origin='legacy' AND NEW.origin='supplied' AND NEW.envelope IS NOT NULL
     AND EXISTS (SELECT 1 FROM tasks JOIN claims USING(task_id)
                 WHERE task_id=OLD.task_id AND desired!='removed' AND released=0
                   AND frozen_after_restore=0))
 OR (NEW.origin=OLD.origin AND NEW.v1 IS OLD.v1 AND NEW.v2 IS OLD.v2
     AND NEW.digest IS OLD.digest AND OLD.envelope IS NOT NULL AND NEW.envelope IS NULL
     AND EXISTS (SELECT 1 FROM tasks WHERE task_id=OLD.task_id AND released=1)))
BEGIN SELECT RAISE(ABORT,'immutable metainfo'); END;
CREATE TRIGGER protect_metainfo_delete BEFORE DELETE ON task_metainfo
BEGIN SELECT RAISE(ABORT,'immutable metainfo'); END;

-- Open and registration check the same relationship without hashing or
-- copying any envelope. A missing record never counts as an absent input.
CREATE VIEW metainfo_inventory AS
SELECT x.task_id,t.released,m.origin,m.v1,m.v2,m.digest,
       (m.task_id IS NOT NULL
        AND m.origin IN ('legacy','absent','admitted','supplied')
        AND (m.origin IN ('admitted','supplied'))=(m.digest IS NOT NULL)
        AND (m.digest IS NOT NULL)=(m.v1 IS NOT NULL OR m.v2 IS NOT NULL)
        AND (m.v1 IS NULL OR length(m.v1)=20)
        AND (m.v2 IS NULL OR length(m.v2)=32)
        AND (m.digest IS NULL OR length(m.digest)=32)
        AND (m.envelope IS NOT NULL)=(t.released=0 AND m.digest IS NOT NULL)
        AND (m.envelope IS NULL OR length(m.envelope) BETWEEN 1 AND 4194304)) AS complete
  FROM executions x JOIN file_manifests f USING(execution_id)
  JOIN tasks t USING(task_id) LEFT JOIN task_metainfo m USING(task_id)
 WHERE x.active=1;
