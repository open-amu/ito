-- A plain removal can dispose of only the two managed support files.
-- The stronger receipt also covers every current saved reservation.
CREATE TABLE deletion_grants (
    task_id INTEGER PRIMARY KEY REFERENCES host_tasks,
    execution_id INTEGER NOT NULL,
    store_epoch INTEGER NOT NULL REFERENCES store_epochs,
    operation_id INTEGER NOT NULL UNIQUE REFERENCES receipts(operation_id),
    principal_id INTEGER NOT NULL,
    authorization INTEGER NOT NULL CHECK(authorization>0),
    control_version INTEGER NOT NULL CHECK(control_version>1),
    payload_count INTEGER NOT NULL CHECK(payload_count BETWEEN 0 AND 8192),
    checksum BLOB NOT NULL CHECK(length(checksum)=32),
    UNIQUE(task_id,execution_id,store_epoch),
    FOREIGN KEY(execution_id,task_id) REFERENCES executions(execution_id,task_id),
    FOREIGN KEY(operation_id,task_id,principal_id) REFERENCES operations(operation_id,task_id,principal_id)
) STRICT;

-- Close the list by inserting its grant last. A name is never available
-- here, even during the interval before release removes saved_files.
CREATE TABLE deletions (
    number INTEGER PRIMARY KEY CHECK(number>0),
    store_epoch INTEGER NOT NULL,
    task_id INTEGER NOT NULL,
    execution_id INTEGER NOT NULL,
    ordinal INTEGER CHECK(ordinal IN (0,1)),
    file_id BLOB CHECK(length(file_id)=8 AND file_id!=zeroblob(8)),
    file_token BLOB CHECK(length(file_token)=16 AND file_token!=zeroblob(16)),
    object_token BLOB CHECK(length(object_token)=16 AND object_token!=zeroblob(16)),
    parent_token BLOB CHECK(length(parent_token)=16 AND parent_token!=zeroblob(16)),
    inode BLOB CHECK(length(inode)=16 AND inode!=zeroblob(16)),
    folders BLOB CHECK(length(folders)<=992 AND length(folders)%32=0),
    leaf BLOB CHECK(length(leaf)=32),
    phase TEXT NOT NULL CHECK(phase IN ('pending','isolating','isolated','erasing','removed','skipped','unknown')),
    revision INTEGER NOT NULL CHECK(revision>0),
    checksum BLOB NOT NULL CHECK(length(checksum)=32),
    CHECK((ordinal IS NULL)=(file_id IS NOT NULL)
      AND (ordinal IS NULL)=(file_token IS NOT NULL)
      AND (ordinal IS NULL)=(object_token IS NOT NULL)
      AND (ordinal IS NULL)=(parent_token IS NOT NULL)
      AND (ordinal IS NULL)=(inode IS NOT NULL)
      AND (ordinal IS NULL)=(folders IS NOT NULL)
      AND (ordinal IS NULL)=(leaf IS NOT NULL)),
    CHECK(parent_token NOT IN (object_token,file_token)),
    UNIQUE(task_id,file_id),
    UNIQUE(task_id,ordinal),
    FOREIGN KEY(task_id,execution_id,store_epoch)
        REFERENCES deletion_grants(task_id,execution_id,store_epoch) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(execution_id,ordinal) REFERENCES artifacts(execution_id,ordinal),
    FOREIGN KEY(execution_id,file_id) REFERENCES payloads(execution_id,file_id)
) STRICT;

CREATE INDEX pending_deletions ON deletions(store_epoch,number)
 WHERE phase IN ('pending','isolating','isolated','erasing');
CREATE INDEX deletion_members ON deletions(task_id,number);
-- A replacement can keep the same logical file token but introduce a
-- different physical object. A live claim on either one takes priority.
CREATE INDEX claimed_saved_objects ON saved_files(object_token);

CREATE VIEW managed_cleanup AS
SELECT h.task_id,h.principal_id,x.execution_id,f.container_token
  FROM host_tasks h JOIN executions x USING(task_id)
  JOIN file_manifests f USING(execution_id)
  JOIN artifacts a ON a.execution_id=x.execution_id AND a.ordinal=0
  JOIN artifacts b ON b.execution_id=x.execution_id AND b.ordinal=1
 WHERE x.active=1 AND f.file_count=2
   AND a.kind='boundary' AND a.path='edge' AND a.comparison_key='edge'
   AND b.kind='control' AND b.path='checkpoint' AND b.comparison_key='checkpoint';

CREATE TRIGGER guard_deletion BEFORE INSERT ON deletions
WHEN NEW.phase!='pending' OR NEW.revision!=1
  OR EXISTS (SELECT 1 FROM deletion_grants WHERE task_id=NEW.task_id)
  OR EXISTS (SELECT 1 FROM deletions WHERE number=NEW.number)
  OR EXISTS (SELECT 1 FROM deletions WHERE task_id=NEW.task_id AND file_id=NEW.file_id)
  OR EXISTS (SELECT 1 FROM deletions WHERE task_id=NEW.task_id AND ordinal=NEW.ordinal)
  OR (NEW.file_id IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM payloads p JOIN payload_claims c USING(execution_id,file_token)
        JOIN saved_files s ON s.task_id=NEW.task_id AND s.file_token=p.file_token
       WHERE p.execution_id=NEW.execution_id AND p.file_id=NEW.file_id
         AND p.file_token=NEW.file_token AND s.object_token=NEW.object_token
         AND s.parent_token=NEW.parent_token AND s.inode=NEW.inode
         AND hex(p.file_id)=printf('%016X',s.file_id)))
BEGIN SELECT RAISE(ABORT,'invalid deletion member'); END;

CREATE TRIGGER guard_deletion_grant BEFORE INSERT ON deletion_grants
WHEN EXISTS (SELECT 1 FROM deletion_grants WHERE task_id=NEW.task_id OR operation_id=NEW.operation_id)
  OR NEW.payload_count+2!=(SELECT count(*) FROM deletions WHERE task_id=NEW.task_id)
  OR 2!=(SELECT count(ordinal) FROM deletions WHERE task_id=NEW.task_id)
  OR NOT EXISTS (
      SELECT 1 FROM managed_cleanup h JOIN tasks t USING(task_id)
        JOIN claims c USING(task_id,execution_id,output_id)
        JOIN operations p USING(task_id,principal_id)
        JOIN receipts r USING(operation_id,task_id,principal_id)
        JOIN store_meta s USING(store_epoch,profile_id) JOIN principals a USING(principal_id)
       WHERE t.task_id=NEW.task_id AND h.execution_id=NEW.execution_id AND s.store_epoch=NEW.store_epoch
         AND t.released=0 AND t.desired='removed' AND t.control_version=NEW.control_version
         AND p.kind='remove' AND p.operation_id=NEW.operation_id AND p.principal_id=NEW.principal_id
         AND a.active=1 AND a.authorization=NEW.authorization AND t.control_version=r.control_version
         AND t.updated_seq=r.seq AND r.revision=t.revision
         AND ((NEW.payload_count=0 AND hex(r.fingerprint)=printf('02%016X%016X',t.task_id,t.control_version-1))
          OR (NEW.payload_count>0 AND hex(r.fingerprint)=printf('08%016X%016X',t.task_id,t.control_version-1)
           AND NEW.payload_count=(SELECT count(*) FROM saved_files WHERE task_id=t.task_id)
           AND NEW.payload_count=(SELECT count(*) FROM payloads WHERE execution_id=h.execution_id)
           AND EXISTS (SELECT 1 FROM recovery_barrier WHERE store_epoch=NEW.store_epoch AND verified=1))))
BEGIN SELECT RAISE(ABORT,'invalid deletion grant'); END;

CREATE TRIGGER protect_deletion_grant BEFORE UPDATE ON deletion_grants
BEGIN SELECT RAISE(ABORT,'immutable deletion grant'); END;
CREATE TRIGGER retain_deletion_grant BEFORE DELETE ON deletion_grants
BEGIN SELECT RAISE(ABORT,'immutable deletion grant'); END;
CREATE TRIGGER retain_deletion BEFORE DELETE ON deletions
BEGIN SELECT RAISE(ABORT,'immutable deletion member'); END;

-- Both release paths must have completed. A recovered owner can never
-- act on another epoch's queue, or on a now occupied object.
CREATE VIEW ready_deletions AS
SELECT d.number,d.task_id,d.store_epoch
  FROM deletions d JOIN deletion_grants g USING(task_id,execution_id,store_epoch)
  JOIN managed_cleanup h USING(task_id,execution_id,principal_id)
  JOIN tasks t USING(task_id,control_version)
  JOIN store_meta s USING(store_epoch) JOIN recovery_barrier r USING(store_epoch)
  LEFT JOIN artifacts a ON a.execution_id=d.execution_id AND a.ordinal=d.ordinal
 WHERE d.phase IN ('pending','isolating','isolated','erasing')
   AND t.desired='removed' AND t.released=1 AND t.frozen_after_restore=0 AND r.verified=1
   AND NOT EXISTS (SELECT 1 FROM claims WHERE execution_id=d.execution_id)
   AND NOT EXISTS (SELECT 1 FROM bindings WHERE execution_id=d.execution_id AND active=1)
   AND NOT EXISTS (SELECT 1 FROM file_claims WHERE container_token=h.container_token)
   AND NOT EXISTS (SELECT 1 FROM payload_claims
                    WHERE file_token IN (coalesce(d.file_token,a.file_token),d.object_token))
   AND NOT EXISTS (SELECT 1 FROM file_claims
                    WHERE file_token IN (coalesce(d.file_token,a.file_token),d.object_token))
   AND NOT EXISTS (SELECT 1 FROM saved_files
                    WHERE object_token IN (coalesce(d.file_token,a.file_token),d.object_token));

CREATE TRIGGER protect_deletion BEFORE UPDATE ON deletions
WHEN NEW.number!=OLD.number OR NEW.store_epoch!=OLD.store_epoch OR NEW.task_id!=OLD.task_id
  OR NEW.execution_id!=OLD.execution_id OR NEW.ordinal IS NOT OLD.ordinal
  OR NEW.file_id IS NOT OLD.file_id OR NEW.file_token IS NOT OLD.file_token
  OR NEW.object_token IS NOT OLD.object_token OR NEW.parent_token IS NOT OLD.parent_token
  OR NEW.inode IS NOT OLD.inode OR NEW.folders IS NOT OLD.folders OR NEW.leaf IS NOT OLD.leaf
  OR NEW.checksum=OLD.checksum OR NEW.revision!=OLD.revision+1
  OR NOT EXISTS (SELECT 1 FROM ready_deletions WHERE number=OLD.number)
  OR NOT ((OLD.phase='pending' AND NEW.phase IN ('isolating','skipped'))
       OR (OLD.phase='isolating' AND NEW.phase IN ('isolated','skipped','pending'))
       OR (OLD.phase='isolated' AND NEW.phase IN ('erasing','skipped'))
       OR (OLD.phase='erasing' AND NEW.phase IN ('removed','skipped','unknown','isolated')))
BEGIN SELECT RAISE(ABORT,'invalid deletion transition'); END;
