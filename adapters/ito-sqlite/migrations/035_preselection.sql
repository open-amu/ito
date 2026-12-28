-- A verified layout can be reserved before the first dispatch. Only the
-- matching create result can install its writer, exactly once.
PRAGMA defer_foreign_keys = ON;
CREATE TEMP TABLE prior_layouts AS SELECT * FROM content_layouts;
DROP TABLE content_layouts;
CREATE TABLE content_layouts (
    execution_id INTEGER PRIMARY KEY REFERENCES file_manifests,
    binding_id INTEGER UNIQUE,
    manifest_id INTEGER NOT NULL CHECK(manifest_id>0),
    layout BLOB NOT NULL CHECK(length(layout) BETWEEN 24 AND 131080 AND length(layout)%16=8),
    FOREIGN KEY(execution_id,binding_id) REFERENCES bindings(execution_id,binding_id),
    UNIQUE(execution_id,manifest_id)
) STRICT;
INSERT INTO content_layouts SELECT * FROM prior_layouts;
DROP TABLE temp.prior_layouts;

CREATE TRIGGER guard_metadata_layout BEFORE INSERT ON content_layouts
WHEN EXISTS (
    SELECT 1 FROM metadata_source_sets s JOIN executions x USING(task_id)
    WHERE x.execution_id=NEW.execution_id AND (NEW.manifest_id!=s.manifest_id OR NEW.layout!=s.layout))
BEGIN SELECT RAISE(ABORT,'supplement layout mismatch'); END;

CREATE TRIGGER protect_content_layouts_update BEFORE UPDATE ON content_layouts
WHEN OLD.binding_id IS NOT NULL OR NEW.binding_id IS NULL
  OR OLD.execution_id!=NEW.execution_id OR OLD.manifest_id!=NEW.manifest_id OR OLD.layout!=NEW.layout
  OR NOT EXISTS (
      SELECT 1 FROM outbox o JOIN selection_heads h USING(execution_id)
      WHERE o.kind='create' AND o.execution_id=NEW.execution_id AND o.state='confirmed'
        AND o.binding_id=NEW.binding_id AND h.selection_version=h.pending_version
        AND h.confirmed_version IS NULL AND h.confirmations=0 AND h.rejections=0)
BEGIN SELECT RAISE(ABORT,'immutable content_layouts'); END;
CREATE TRIGGER protect_content_layouts_delete BEFORE DELETE ON content_layouts
BEGIN SELECT RAISE(ABORT,'immutable content_layouts'); END;

-- An unsent prefix consumes versions without producing picker observations.
-- Preserve the original columns. The receipt and first dispatch determine
-- the boundary even after priorities have changed again on the live writer.
CREATE TEMP TABLE prior_heads AS SELECT * FROM selection_heads;
DROP TABLE selection_heads;
CREATE TABLE selection_heads (
    execution_id INTEGER PRIMARY KEY,
    selection_version INTEGER NOT NULL CHECK(selection_version>0),
    pending_version INTEGER CHECK(pending_version BETWEEN 1 AND selection_version),
    confirmed_version INTEGER CHECK(confirmed_version BETWEEN 1 AND selection_version),
    confirmations INTEGER NOT NULL CHECK(confirmations>=0),
    rejections INTEGER NOT NULL CHECK(rejections BETWEEN 0 AND selection_version),
    CHECK(rejections<=selection_version-(pending_version IS NOT NULL)-(confirmed_version IS NOT NULL)),
    CHECK(confirmed_version IS NULL OR confirmations>0),
    CHECK(pending_version IS NULL OR pending_version=selection_version OR confirmations>0),
    CHECK(pending_version IS NULL OR confirmed_version IS NULL OR
          (confirmed_version<pending_version AND pending_version=selection_version)),
    CHECK(rejections>0 OR coalesce(pending_version,confirmed_version,0)=selection_version),
    FOREIGN KEY(execution_id,selection_version) REFERENCES selections(execution_id,selection_version),
    FOREIGN KEY(execution_id,pending_version) REFERENCES selections(execution_id,selection_version),
    FOREIGN KEY(execution_id,confirmed_version) REFERENCES selections(execution_id,selection_version)
) STRICT;
INSERT INTO selection_heads SELECT * FROM prior_heads;
DROP TABLE temp.prior_heads;

CREATE INDEX prior_selection_intent ON operations(task_id,operation_id) WHERE kind IN ('pause','resume');
CREATE VIEW replaceable_selections AS
SELECT h.execution_id FROM selection_heads h
  JOIN content_layouts l USING(execution_id) JOIN executions x USING(execution_id)
  JOIN tasks t USING(task_id) JOIN claims c USING(task_id,execution_id)
  JOIN outbox o USING(execution_id) JOIN selections s USING(execution_id,selection_version)
 WHERE x.active=1 AND t.desired='paused' AND l.binding_id IS NULL AND s.operation_id IS NOT NULL
   AND h.pending_version=h.selection_version AND h.confirmations=0 AND h.rejections=0
   AND o.kind='create' AND o.state='ready' AND o.last_attempt IS NULL;

CREATE TRIGGER guard_selection_head BEFORE UPDATE ON selection_heads
WHEN NEW.execution_id!=OLD.execution_id
  OR NEW.selection_version NOT BETWEEN OLD.selection_version AND OLD.selection_version+1
  OR NEW.confirmations NOT BETWEEN OLD.confirmations AND OLD.confirmations+1
  OR NEW.rejections NOT BETWEEN OLD.rejections AND OLD.rejections+1
  OR (NEW.selection_version>OLD.selection_version AND OLD.pending_version IS NOT NULL AND (
      NEW.pending_version IS NOT NEW.selection_version OR NEW.confirmations!=0 OR NEW.rejections!=0
      OR NOT EXISTS (SELECT 1 FROM replaceable_selections WHERE execution_id=OLD.execution_id)))
  OR EXISTS (SELECT 1 FROM selection_rejections r WHERE r.execution_id=NEW.execution_id
              AND r.selection_version IN (NEW.pending_version,NEW.confirmed_version))
BEGIN SELECT RAISE(ABORT,'invalid selection history'); END;

DROP TRIGGER check_selection;
CREATE TRIGGER check_selection BEFORE INSERT ON selections
BEGIN
    SELECT RAISE(ABORT,'invalid selection version')
      WHERE NEW.selection_version != coalesce((SELECT selection_version+1 FROM selection_heads
            WHERE execution_id=NEW.execution_id AND (pending_version IS NULL OR EXISTS (
                SELECT 1 FROM replaceable_selections WHERE execution_id=NEW.execution_id))),1);
    SELECT RAISE(ABORT,'invalid selection operation') WHERE NEW.operation_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM operations JOIN executions USING(task_id)
        WHERE execution_id=NEW.execution_id AND operation_id=NEW.operation_id AND kind='select');
END;
