-- Created earlier in the same v17 upgrade. A reviewed reservation is
-- retained as terminal evidence. Without an inode it grants no deletion.
-- The first 32 priority bytes stay fixed. Extend only to the last set bit's byte.

DROP TABLE deletion_grants;
CREATE TABLE deletion_grants (
    task_id INTEGER PRIMARY KEY REFERENCES host_tasks,
    execution_id INTEGER NOT NULL,
    store_epoch INTEGER NOT NULL REFERENCES store_epochs,
    operation_id INTEGER NOT NULL UNIQUE REFERENCES receipts(operation_id),
    principal_id INTEGER NOT NULL,
    authorization INTEGER NOT NULL CHECK(authorization>0),
    control_version INTEGER NOT NULL CHECK(control_version>1),
    payload_count INTEGER NOT NULL CHECK(payload_count>=0),
    checksum BLOB NOT NULL CHECK(length(checksum)=32),
    UNIQUE(task_id,execution_id,store_epoch),
    FOREIGN KEY(execution_id,task_id) REFERENCES executions(execution_id,task_id),
    FOREIGN KEY(operation_id,task_id,principal_id) REFERENCES operations(operation_id,task_id,principal_id)
) STRICT;
CREATE TRIGGER guard_removal_review BEFORE INSERT ON deletion_grants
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
CREATE TRIGGER protect_removal_review BEFORE UPDATE ON deletion_grants
BEGIN SELECT RAISE(ABORT,'immutable deletion grant'); END;
CREATE TRIGGER retain_removal_review BEFORE DELETE ON deletion_grants
BEGIN SELECT RAISE(ABORT,'immutable deletion grant'); END;

DROP TABLE deletions;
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
      AND (ordinal IS NULL)=(inode IS NOT NULL OR
          (file_id IS NOT NULL AND object_token=file_token AND phase='skipped' AND revision=1))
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
CREATE TRIGGER guard_reviewed_object BEFORE INSERT ON deletions
WHEN NEW.revision!=1
  OR NEW.phase!=CASE WHEN NEW.file_id IS NOT NULL AND NEW.inode IS NULL
                     THEN 'skipped' ELSE 'pending' END
  OR EXISTS (SELECT 1 FROM deletion_grants WHERE task_id=NEW.task_id)
  OR EXISTS (SELECT 1 FROM deletions WHERE number=NEW.number)
  OR EXISTS (SELECT 1 FROM deletions WHERE task_id=NEW.task_id AND file_id=NEW.file_id)
  OR EXISTS (SELECT 1 FROM deletions WHERE task_id=NEW.task_id AND ordinal=NEW.ordinal)
  OR (NEW.file_id IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM payloads p JOIN payload_claims c USING(execution_id,file_token)
        JOIN saved_files s ON s.task_id=NEW.task_id AND s.file_token=p.file_token
       WHERE p.execution_id=NEW.execution_id AND p.file_id=NEW.file_id
         AND p.file_token=NEW.file_token AND s.object_token=NEW.object_token
         AND s.parent_token=NEW.parent_token AND s.inode IS NEW.inode
         AND hex(p.file_id)=printf('%016X',s.file_id)))
BEGIN SELECT RAISE(ABORT,'invalid deletion member'); END;
CREATE TRIGGER retain_reviewed_object BEFORE DELETE ON deletions
BEGIN SELECT RAISE(ABORT,'immutable deletion member'); END;
CREATE TRIGGER protect_reviewed_object BEFORE UPDATE ON deletions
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

DROP TABLE task_edits;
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
        OR (kind='files' AND length(operand)>=56 AND
            (length(operand)=56 OR substr(operand,-1)!=X'00') AND
            substr(operand,1,8)>zeroblob(8) AND substr(operand,1,1)<X'80' AND
            substr(operand,9,8)>zeroblob(8) AND substr(operand,9,1)<X'80' AND
            substr(operand,17,8)>zeroblob(8) AND substr(operand,17,1)<X'80')),
    digest BLOB NOT NULL CHECK(length(digest)=32),
    PRIMARY KEY(task_id,control_version)
) STRICT;
CREATE INDEX prior_setting ON task_edits(task_id,kind,control_version);
CREATE INDEX last_move ON task_edits(operation_id) WHERE kind='queue';
CREATE TRIGGER guard_setting_receipt BEFORE INSERT ON task_edits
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
CREATE TRIGGER protect_setting_receipt BEFORE UPDATE ON task_edits
BEGIN SELECT RAISE(ABORT,'immutable task edit'); END;
CREATE TRIGGER retain_setting_receipt BEFORE DELETE ON task_edits
BEGIN SELECT RAISE(ABORT,'retained task edit'); END;
CREATE INDEX prior_tracker_command ON task_edits(task_id,operation_id)
    WHERE kind='trackers';
CREATE TRIGGER require_setting_predecessor BEFORE INSERT ON task_edits
WHEN NEW.kind IN ('queue','limits','files') AND NOT EXISTS (
    SELECT 1 FROM receipts r JOIN operations o USING(operation_id,task_id,principal_id)
    LEFT JOIN task_edits e USING(operation_id,task_id,control_version)
    WHERE r.task_id=NEW.task_id AND r.control_version=NEW.control_version-1
      AND r.operation_id<NEW.operation_id AND (o.kind!='configure_task' OR e.operation_id IS NOT NULL))
BEGIN SELECT RAISE(ABORT,'missing previous control'); END;
CREATE INDEX sealed_tracker_edits ON task_edits(operation_id)
    WHERE kind='trackers' AND operand!=zeroblob(34);
CREATE TRIGGER guard_connection_operand BEFORE INSERT ON task_edits
WHEN NEW.kind='limits' AND NOT EXISTS (
    SELECT 1 FROM network_cutover WHERE hex(substr(NEW.operand,1,4))<=printf('%08X',max_connections))
BEGIN SELECT RAISE(ABORT,'too many task connections'); END;
