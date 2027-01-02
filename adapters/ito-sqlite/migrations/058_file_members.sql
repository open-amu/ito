-- v16 can contain every table below, including inactive selections.
-- Restore all rows before installing insertion guards for new claims.
-- Only the actual layout determines membership.
PRAGMA defer_foreign_keys = ON;

CREATE TEMP TABLE prior_file_manifests AS SELECT * FROM file_manifests;
DROP TABLE file_manifests;
CREATE TABLE file_manifests (
    execution_id INTEGER PRIMARY KEY REFERENCES executions,
    root_token BLOB NOT NULL CHECK(length(root_token)=16 AND root_token!=zeroblob(16)),
    container_token BLOB NOT NULL CHECK(length(container_token)=16 AND container_token!=zeroblob(16)),
    file_count INTEGER NOT NULL CHECK(file_count>0),
    CHECK(root_token!=container_token),
    UNIQUE(execution_id,container_token)
) STRICT;
INSERT INTO file_manifests SELECT * FROM prior_file_manifests;
DROP TABLE temp.prior_file_manifests;
CREATE TRIGGER protect_manifest_update BEFORE UPDATE ON file_manifests
BEGIN SELECT RAISE(ABORT,'immutable manifest'); END;
CREATE TRIGGER protect_manifest_delete BEFORE DELETE ON file_manifests
BEGIN SELECT RAISE(ABORT,'immutable manifest'); END;

CREATE TEMP TABLE prior_artifacts AS SELECT * FROM artifacts;
DROP TABLE artifacts;
CREATE TABLE artifacts (
    execution_id INTEGER NOT NULL REFERENCES file_manifests,
    ordinal INTEGER NOT NULL CHECK(ordinal>=0),
    path TEXT NOT NULL CHECK(length(CAST(path AS BLOB)) BETWEEN 1 AND 1024),
    comparison_key TEXT NOT NULL CHECK(length(CAST(comparison_key AS BLOB)) BETWEEN 1 AND 4096),
    kind TEXT NOT NULL CHECK(kind IN ('payload','boundary','temporary','control','hidden')),
    file_token BLOB NOT NULL CHECK(length(file_token)=16 AND file_token!=zeroblob(16)),
    PRIMARY KEY(execution_id,ordinal),
    UNIQUE(execution_id,path),
    UNIQUE(execution_id,comparison_key),
    UNIQUE(execution_id,ordinal,file_token)
) STRICT;
INSERT INTO artifacts SELECT * FROM prior_artifacts;
DROP TABLE temp.prior_artifacts;
CREATE TRIGGER protect_artifact_update BEFORE UPDATE ON artifacts
BEGIN SELECT RAISE(ABORT,'immutable artifact'); END;
CREATE TRIGGER protect_artifact_delete BEFORE DELETE ON artifacts
BEGIN SELECT RAISE(ABORT,'immutable artifact'); END;
CREATE TRIGGER check_artifact BEFORE INSERT ON artifacts
BEGIN
    SELECT RAISE(ABORT,'invalid artifact') WHERE NOT EXISTS (
        SELECT 1 FROM file_manifests WHERE execution_id=NEW.execution_id
        AND NEW.ordinal<file_count
        AND NEW.file_token NOT IN (root_token,container_token));

    -- The two unique path indexes answer each ancestor lookup and
    -- descendant range. Scanning every older file would be quadratic.
    SELECT RAISE(ABORT,'overlapping artifacts') WHERE EXISTS (
        WITH RECURSIVE slash(i) AS (
            VALUES(instr(NEW.path,'/'))
            UNION ALL
            SELECT i+instr(substr(NEW.path,i+1),'/') FROM slash
             WHERE i>0 AND instr(substr(NEW.path,i+1),'/')>0)
        SELECT 1 FROM slash JOIN artifacts a ON a.execution_id=NEW.execution_id
           AND a.path=substr(NEW.path,1,i-1) WHERE i>0)
    OR EXISTS (SELECT 1 FROM artifacts a WHERE a.execution_id=NEW.execution_id
        AND a.path>=NEW.path||'/' AND a.path<NEW.path||'0');
    SELECT RAISE(ABORT,'overlapping artifacts') WHERE EXISTS (
        WITH RECURSIVE slash(i) AS (
            VALUES(instr(NEW.comparison_key,'/'))
            UNION ALL
            SELECT i+instr(substr(NEW.comparison_key,i+1),'/') FROM slash
             WHERE i>0 AND instr(substr(NEW.comparison_key,i+1),'/')>0)
        SELECT 1 FROM slash JOIN artifacts a ON a.execution_id=NEW.execution_id
           AND a.comparison_key=substr(NEW.comparison_key,1,i-1) WHERE i>0)
    OR EXISTS (SELECT 1 FROM artifacts a WHERE a.execution_id=NEW.execution_id
        AND a.comparison_key>=NEW.comparison_key||'/' AND a.comparison_key<NEW.comparison_key||'0');
END;

CREATE TEMP TABLE prior_content_layouts AS SELECT * FROM content_layouts;
DROP TABLE content_layouts;
CREATE TABLE content_layouts (
    execution_id INTEGER PRIMARY KEY REFERENCES file_manifests,
    binding_id INTEGER UNIQUE,
    manifest_id INTEGER NOT NULL CHECK(manifest_id>0),
    layout BLOB NOT NULL CHECK(length(layout)>=24 AND length(layout)%16=8),
    FOREIGN KEY(execution_id,binding_id) REFERENCES bindings(execution_id,binding_id),
    UNIQUE(execution_id,manifest_id)
) STRICT;
INSERT INTO content_layouts SELECT * FROM prior_content_layouts;
DROP TABLE temp.prior_content_layouts;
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
CREATE TRIGGER guard_preselection BEFORE INSERT ON content_layouts
WHEN NEW.binding_id IS NULL AND NOT EXISTS (
    SELECT 1 FROM executions x JOIN claims c USING(execution_id,task_id) JOIN outbox o USING(execution_id)
    LEFT JOIN task_metainfo m USING(task_id) LEFT JOIN retirements r USING(execution_id)
    WHERE x.execution_id=NEW.execution_id AND x.active=1 AND o.kind='create'
      AND o.state='ready' AND o.last_attempt IS NULL
      AND ((r.manifest_id=NEW.manifest_id AND r.selection_execution IS NOT NULL)
        OR ((x.generation=1 OR r.execution_id IS NOT NULL) AND r.manifest_id IS NULL
            AND m.origin IN ('admitted','supplied') AND m.envelope IS NOT NULL)))
BEGIN SELECT RAISE(ABORT,'missing source for preselection'); END;
CREATE TRIGGER guard_retired_layout BEFORE INSERT ON content_layouts
WHEN EXISTS (SELECT 1 FROM retirements r JOIN content_layouts l ON l.execution_id=r.layout_execution
        WHERE r.execution_id=NEW.execution_id AND (l.manifest_id!=NEW.manifest_id OR l.layout!=NEW.layout))
BEGIN SELECT RAISE(ABORT,'changed retired layout'); END;

CREATE TEMP TABLE prior_selections AS SELECT * FROM selections;
DROP TABLE selections;
CREATE TABLE selections (
    execution_id INTEGER NOT NULL,
    manifest_id INTEGER NOT NULL,
    selection_version INTEGER NOT NULL CHECK(selection_version>0),
    operation_id INTEGER UNIQUE REFERENCES operations,
    member_count INTEGER NOT NULL CHECK(member_count>0),
    PRIMARY KEY(execution_id,selection_version),
    UNIQUE(execution_id,manifest_id,selection_version),
    FOREIGN KEY(execution_id,manifest_id) REFERENCES content_layouts(execution_id,manifest_id)
) STRICT;
INSERT INTO selections SELECT * FROM prior_selections;
DROP TABLE temp.prior_selections;
CREATE TRIGGER protect_selections_update BEFORE UPDATE ON selections
BEGIN SELECT RAISE(ABORT,'immutable selections'); END;
CREATE TRIGGER protect_selections_delete BEFORE DELETE ON selections
BEGIN SELECT RAISE(ABORT,'immutable selections'); END;
CREATE TRIGGER check_inherited_selection BEFORE INSERT ON selections
WHEN NEW.operation_id IS NULL
BEGIN
    SELECT RAISE(ABORT,'missing handoff') WHERE NEW.selection_version!=1 OR NOT EXISTS (
        SELECT 1 FROM execution_handoffs WHERE execution_id=NEW.execution_id AND manifest_id=NEW.manifest_id);
END;
CREATE TRIGGER check_selection_membership BEFORE INSERT ON selections
BEGIN
    SELECT RAISE(ABORT,'too many selected members') WHERE
        NEW.member_count>(SELECT (length(layout)-8)/16 FROM content_layouts
                          WHERE execution_id=NEW.execution_id);
    SELECT RAISE(ABORT,'invalid selection version')
      WHERE NEW.selection_version != coalesce((SELECT selection_version+1 FROM selection_heads
            WHERE execution_id=NEW.execution_id AND (pending_version IS NULL OR EXISTS (
                SELECT 1 FROM replaceable_selections WHERE execution_id=NEW.execution_id))),1);
    SELECT RAISE(ABORT,'invalid selection operation') WHERE NEW.operation_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM operations p JOIN executions x USING(task_id)
         LEFT JOIN host_tasks h USING(task_id)
         WHERE x.execution_id=NEW.execution_id AND p.operation_id=NEW.operation_id AND
            CASE WHEN x.generation=1 AND NEW.selection_version=1 AND h.task_id IS NOT NULL
                 THEN p.kind='create' AND p.operation_id=h.operation_id
                 ELSE p.kind='select' END);
END;

CREATE TEMP TABLE prior_metadata_source_sets AS SELECT * FROM metadata_source_sets;
DROP TABLE metadata_source_sets;
CREATE TABLE metadata_source_sets (
    task_id INTEGER PRIMARY KEY REFERENCES tasks,
    profile_id INTEGER NOT NULL CHECK (profile_id>0),
    source_id INTEGER NOT NULL CHECK (source_id>0),
    execution_id INTEGER NOT NULL REFERENCES file_manifests,
    binding_id INTEGER NOT NULL,
    manifest_id INTEGER NOT NULL CHECK (manifest_id>0),
    layout BLOB NOT NULL CHECK (length(layout)>=24 AND length(layout)%16=8),
    entry_count INTEGER NOT NULL CHECK (entry_count BETWEEN 1 AND 128),
    tag BLOB NOT NULL CHECK (length(tag)=32),
    FOREIGN KEY (execution_id,task_id) REFERENCES executions(execution_id,task_id),
    FOREIGN KEY (execution_id,binding_id) REFERENCES bindings(execution_id,binding_id)
) STRICT;
INSERT INTO metadata_source_sets SELECT * FROM prior_metadata_source_sets;
DROP TABLE temp.prior_metadata_source_sets;
CREATE TRIGGER guard_metadata_source_set BEFORE INSERT ON metadata_source_sets
BEGIN
    SELECT RAISE(ABORT,'invalid metadata admission') WHERE
        EXISTS (SELECT 1 FROM metadata_source_sets WHERE task_id=NEW.task_id)
        OR EXISTS (SELECT 1 FROM network_source_sets WHERE task_id=NEW.task_id AND tag=NEW.tag)
        OR NOT EXISTS (
            SELECT 1 FROM tasks t JOIN executions x USING(task_id)
            JOIN claims c USING(execution_id,task_id) JOIN bindings b USING(execution_id)
            JOIN outbox o USING(execution_id,binding_id)
            JOIN store_meta m ON m.singleton=1 JOIN recovery_barrier r USING(store_epoch)
            WHERE t.task_id=NEW.task_id AND t.source_id=NEW.source_id AND m.profile_id=NEW.profile_id
              AND t.released=0 AND t.desired!='removed' AND t.frozen_after_restore=0
              AND x.execution_id=NEW.execution_id AND x.active=1 AND r.verified=1
              AND b.binding_id=NEW.binding_id AND b.active=1 AND o.kind='create'
              AND o.state='confirmed' AND o.result='applied' AND o.last_attempt=b.attempt
              AND NOT EXISTS (SELECT 1 FROM quarantines q WHERE q.execution_id=x.execution_id));
    SELECT RAISE(ABORT,'metadata layout mismatch') WHERE EXISTS (
        SELECT 1 FROM content_layouts l JOIN executions x USING(execution_id)
        WHERE x.task_id=NEW.task_id AND (l.manifest_id!=NEW.manifest_id OR l.layout!=NEW.layout));
    SELECT RAISE(ABORT,'incomplete metadata sources') WHERE
        (SELECT count(*) FROM metadata_sources WHERE task_id=NEW.task_id)<>NEW.entry_count
        OR (SELECT max(ordinal) FROM metadata_sources WHERE task_id=NEW.task_id)<>NEW.entry_count;
END;
CREATE TRIGGER protect_metadata_source_set_update BEFORE UPDATE ON metadata_source_sets
BEGIN SELECT RAISE(ABORT,'immutable metadata set'); END;
CREATE TRIGGER protect_metadata_source_set_delete BEFORE DELETE ON metadata_source_sets
BEGIN SELECT RAISE(ABORT,'immutable metadata set'); END;
