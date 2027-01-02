-- A checkpoint's bitmap is at most 256 KiB. Retained v16 rows may no
-- longer be issuable (the writer retired). Restore all original columns
-- and checksums before reinstalling the four publication guards.
PRAGMA defer_foreign_keys = ON;
CREATE TEMP TABLE prior_checkpoints AS SELECT * FROM checkpoints;
DROP TABLE checkpoints;
CREATE TABLE checkpoints (
    execution_id INTEGER NOT NULL,
    serial INTEGER NOT NULL CHECK(serial>0),
    issued_epoch INTEGER NOT NULL REFERENCES store_epochs,
    binding_id INTEGER NOT NULL,
    selection_version INTEGER NOT NULL,
    format_version INTEGER NOT NULL CHECK(format_version=1),
    driver TEXT NOT NULL CHECK(length(CAST(driver AS BLOB)) BETWEEN 1 AND 64),
    context BLOB NOT NULL CHECK(length(context)=32),
    piece_count INTEGER NOT NULL CHECK(piece_count BETWEEN 1 AND 2097152),
    verified BLOB NOT NULL CHECK(length(verified)=(piece_count+7)/8),
    needs_recheck INTEGER NOT NULL CHECK(needs_recheck IN (0,1)),
    counters BLOB NOT NULL CHECK(length(counters)=49),
    digest BLOB NOT NULL CHECK(length(digest)=32),
    active_counter BLOB
        CHECK(active_counter IS NULL OR (length(active_counter)=8 AND active_counter!=zeroblob(8))),
    drained_after_resume INTEGER
        CHECK(drained_after_resume IS NULL OR drained_after_resume>=0),
    PRIMARY KEY(execution_id,serial),
    FOREIGN KEY(execution_id,binding_id) REFERENCES bindings(execution_id,binding_id),
    FOREIGN KEY(execution_id,selection_version) REFERENCES selections(execution_id,selection_version)
) STRICT;
INSERT INTO checkpoints SELECT * FROM temp.prior_checkpoints;
DROP TABLE temp.prior_checkpoints;
CREATE TRIGGER check_checkpoint BEFORE INSERT ON checkpoints
BEGIN
    SELECT RAISE(ABORT,'checkpoint out of order')
      WHERE NEW.serial!=1+coalesce((SELECT max(serial) FROM checkpoints
              WHERE execution_id=NEW.execution_id),0);
    SELECT RAISE(ABORT,'unconfirmed checkpoint') WHERE NOT EXISTS (
        SELECT 1 FROM content_layouts l JOIN selection_heads h USING(execution_id)
          JOIN store_meta m ON m.singleton=1
        WHERE l.execution_id=NEW.execution_id AND l.binding_id=NEW.binding_id
          AND h.pending_version IS NULL AND h.confirmed_version=NEW.selection_version
          AND m.store_epoch=NEW.issued_epoch);
END;

CREATE TRIGGER protect_checkpoint_identity BEFORE UPDATE OF
    execution_id,serial,issued_epoch,binding_id,selection_version ON checkpoints
BEGIN SELECT RAISE(ABORT,'immutable checkpoint identity'); END;
CREATE TRIGGER protect_restart_source BEFORE DELETE ON checkpoints
WHEN EXISTS (SELECT 1 FROM required_sources
              WHERE source=OLD.execution_id AND serial=OLD.serial)
BEGIN SELECT RAISE(ABORT,'checkpoint in use'); END;
CREATE TRIGGER check_meter_fence BEFORE INSERT ON checkpoints
WHEN NEW.drained_after_resume IS NOT NULL
BEGIN
    SELECT RAISE(ABORT,'invalid resume watermark')
    WHERE NEW.drained_after_resume!=coalesce((
        SELECT max(control_id) FROM possible_resumes
         WHERE execution_id=NEW.execution_id AND binding_id=NEW.binding_id
    ),0) OR EXISTS (
        SELECT 1 FROM control_actions
         WHERE binding_id=NEW.binding_id AND state IN ('dispatching','uncertain','stopping')
           AND superseded_epoch IS NULL
    );
END;

-- Keep the original admission, including legacy rows, retired hashes
-- and the exact byte sequence for every surviving envelope.
DROP VIEW metainfo_inventory;
CREATE TEMP TABLE prior_metainfo AS SELECT * FROM task_metainfo;
DROP TABLE task_metainfo;
CREATE TABLE task_metainfo (
    task_id INTEGER PRIMARY KEY REFERENCES tasks,
    origin TEXT NOT NULL CHECK(origin IN ('legacy','absent','admitted','supplied')),
    v1 BLOB CHECK(length(v1)=20),
    v2 BLOB CHECK(length(v2)=32),
    digest BLOB CHECK(length(digest)=32),
    envelope BLOB CHECK(length(envelope) BETWEEN 1 AND 104857600),
    CHECK((origin IN ('admitted','supplied'))=(digest IS NOT NULL)),
    CHECK((digest IS NOT NULL)=(v1 IS NOT NULL OR v2 IS NOT NULL)),
    CHECK(envelope IS NULL OR digest IS NOT NULL)
) STRICT;
INSERT INTO task_metainfo SELECT * FROM temp.prior_metainfo;
DROP TABLE temp.prior_metainfo;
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
        AND (m.envelope IS NULL OR length(m.envelope) BETWEEN 1 AND 104857600)) AS complete
  FROM executions x JOIN file_manifests f USING(execution_id)
  JOIN tasks t USING(task_id) LEFT JOIN task_metainfo m USING(task_id)
 WHERE x.active=1;

-- This table starts empty in the same v17 upgrade. A complete file
-- within a partial selection can also supply proof of damage. Keep the
-- event guard from 051 and the tighter bound from the inherited seal.
DROP TABLE completion_invalidations;
CREATE TABLE completion_invalidations (
    execution_id INTEGER PRIMARY KEY REFERENCES retirements(execution_id),
    revision INTEGER NOT NULL CHECK(revision>1),
    event_seq INTEGER NOT NULL UNIQUE CHECK(event_seq>0),
    piece_index INTEGER NOT NULL CHECK(piece_index BETWEEN 0 AND 2097151)
) STRICT;

-- Projection has advanced the revision but has not cleared coverage yet.
-- The transaction must next clear all three fields and publish that change.
CREATE TRIGGER guard_piece_invalidation BEFORE INSERT ON completion_invalidations
WHEN NOT EXISTS (
    SELECT 1 FROM retirements r JOIN executions x USING(execution_id)
    JOIN tasks t USING(task_id) JOIN claims c USING(execution_id,task_id,output_id)
    JOIN checkpoints k ON k.execution_id=r.meter_execution AND k.serial=r.meter_serial
    JOIN outbox o ON o.execution_id=x.execution_id AND o.kind='create'
    JOIN task_metainfo m ON m.task_id=t.task_id
    JOIN event_cursor w ON w.singleton=1
    JOIN store_meta h ON h.singleton=1
    JOIN recovery_barrier b ON b.store_epoch=h.store_epoch AND b.verified=1
    WHERE r.execution_id=NEW.execution_id AND x.active=1 AND t.desired!='removed'
      AND t.released=0 AND t.frozen_after_restore=0 AND o.state='ready' AND o.last_attempt IS NULL
      AND t.completion IN ('incomplete','wanted_only','all_verified') AND t.checkpoint_serial IS NULL
      AND r.selection_execution IS NOT NULL AND m.envelope IS NOT NULL
      AND t.revision=NEW.revision AND r.revision<NEW.revision
      AND t.updated_seq=NEW.event_seq AND r.event_seq<NEW.event_seq
      AND w.high_water=NEW.event_seq AND w.retained_after<NEW.event_seq
      AND NOT EXISTS (SELECT 1 FROM events WHERE seq=NEW.event_seq)
      AND NEW.piece_index<k.piece_count
      AND NOT EXISTS (SELECT 1 FROM selection_heads WHERE execution_id=r.execution_id)
      AND NOT EXISTS (SELECT 1 FROM attempts WHERE execution_id=r.execution_id))
BEGIN SELECT RAISE(ABORT,'invalid completion invalidation'); END;
CREATE TRIGGER protect_piece_invalidation_update BEFORE UPDATE ON completion_invalidations
BEGIN SELECT RAISE(ABORT,'immutable completion invalidation'); END;
CREATE TRIGGER protect_piece_invalidation_delete BEFORE DELETE ON completion_invalidations
BEGIN SELECT RAISE(ABORT,'immutable completion invalidation'); END;
