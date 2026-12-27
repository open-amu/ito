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

CREATE TRIGGER guard_preselection BEFORE INSERT ON content_layouts
WHEN NEW.binding_id IS NULL AND NOT EXISTS (
    SELECT 1 FROM executions x JOIN task_metainfo m USING(task_id)
    JOIN claims c USING(execution_id,task_id) JOIN outbox o USING(execution_id)
    WHERE x.execution_id=NEW.execution_id AND x.generation=1 AND x.active=1
      AND o.kind='create' AND o.state='ready' AND o.last_attempt IS NULL
      AND m.origin IN ('admitted','supplied') AND m.envelope IS NOT NULL)
BEGIN SELECT RAISE(ABORT,'missing metainfo for preselection'); END;

CREATE TRIGGER protect_content_layouts_update BEFORE UPDATE ON content_layouts
WHEN OLD.binding_id IS NOT NULL OR NEW.binding_id IS NULL
  OR OLD.execution_id!=NEW.execution_id OR OLD.manifest_id!=NEW.manifest_id OR OLD.layout!=NEW.layout
  OR NOT EXISTS (
      SELECT 1 FROM outbox o JOIN selection_heads h USING(execution_id)
      WHERE o.kind='create' AND o.execution_id=NEW.execution_id AND o.state='confirmed'
        AND o.binding_id=NEW.binding_id AND h.selection_version=1 AND h.pending_version=1)
BEGIN SELECT RAISE(ABORT,'immutable content_layouts'); END;
CREATE TRIGGER protect_content_layouts_delete BEFORE DELETE ON content_layouts
BEGIN SELECT RAISE(ABORT,'immutable content_layouts'); END;
