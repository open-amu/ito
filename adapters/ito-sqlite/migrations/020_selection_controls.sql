-- Extend the existing per-binding queue without reissuing an action ID.
-- control_children retains the original keys and all its slot/identity guards.
PRAGMA defer_foreign_keys = ON;
CREATE TEMP TABLE v6_controls AS SELECT * FROM control_actions;
CREATE TEMP TABLE v6_control_sequence AS SELECT seq FROM sqlite_sequence WHERE name='control_actions';
DROP TABLE control_actions;

CREATE TABLE control_actions (
    control_id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (control_id > 0),
    issued_epoch INTEGER NOT NULL REFERENCES store_epochs,
    execution_id INTEGER NOT NULL,
    binding_id INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('pause','resume','stop','select')),
    state TEXT NOT NULL CHECK (state IN
        ('dispatching','uncertain','unpublished','not_applied','pause_required','interrupted','applied','stopping','drained')),
    stop_attempt INTEGER,
    child_count INTEGER CHECK (child_count > 0),
    legacy_stop_attempt INTEGER,
    legacy_rejection_code INTEGER,
    superseded_epoch INTEGER REFERENCES store_epochs,
    manifest_id INTEGER CHECK (manifest_id > 0),
    selection_version INTEGER CHECK (selection_version > 0),
    FOREIGN KEY (execution_id,binding_id) REFERENCES bindings(execution_id,binding_id),
    FOREIGN KEY (execution_id,stop_attempt) REFERENCES attempts(execution_id,attempt),
    FOREIGN KEY (execution_id,manifest_id,selection_version)
        REFERENCES selections(execution_id,manifest_id,selection_version),
    UNIQUE (execution_id,stop_attempt),
    CHECK ((kind = 'select') = (manifest_id IS NOT NULL)),
    CHECK ((kind = 'select') = (selection_version IS NOT NULL)),
    CHECK ((kind = 'stop') = (stop_attempt IS NOT NULL)),
    CHECK (state NOT IN ('drained','stopping') OR kind = 'stop'),
    CHECK (state NOT IN ('pause_required','interrupted') OR kind='select'),
    CHECK (state != 'applied' OR kind != 'stop'),
    CHECK (child_count IS NULL OR state IN ('stopping','drained')),
    CHECK (state != 'drained' OR child_count IS NOT NULL),
    CHECK (legacy_stop_attempt IS NULL OR (kind='stop' AND legacy_stop_attempt=stop_attempt)),
    CHECK (legacy_rejection_code IS NULL OR
           (legacy_stop_attempt IS NOT NULL AND state='not_applied' AND legacy_rejection_code>0)),
    CHECK (superseded_epoch IS NULL OR
           (kind IN ('pause','resume','select') AND state='uncertain' AND superseded_epoch>issued_epoch))
) STRICT;
INSERT INTO control_actions
    (control_id,issued_epoch,execution_id,binding_id,kind,state,stop_attempt,child_count,
     legacy_stop_attempt,legacy_rejection_code,superseded_epoch)
SELECT * FROM v6_controls;
UPDATE sqlite_sequence SET seq=max(seq,(SELECT seq FROM v6_control_sequence))
WHERE name='control_actions' AND EXISTS (SELECT 1 FROM v6_control_sequence);
DROP TABLE temp.v6_controls;
DROP TABLE temp.v6_control_sequence;

CREATE UNIQUE INDEX one_pending_control ON control_actions(binding_id)
    WHERE superseded_epoch IS NULL AND state IN ('dispatching','uncertain','stopping');
CREATE UNIQUE INDEX one_drained_control ON control_actions(binding_id) WHERE state='drained';

-- Find the last grant for an exact version without scanning old deliveries.
CREATE INDEX selection_deliveries ON control_actions(execution_id,selection_version,issued_epoch,control_id)
    WHERE kind='select';

-- A rejected request cannot be sent again. Unpublished keys are retired
-- without rejecting the choice. Restore rechecks in a new history.
CREATE UNIQUE INDEX one_selection_readback ON control_actions(execution_id,selection_version,issued_epoch)
    WHERE kind='select' AND state='applied';

CREATE TRIGGER immutable_stop_total BEFORE UPDATE OF child_count ON control_actions
WHEN OLD.child_count IS NOT NULL AND OLD.child_count IS NOT NEW.child_count
BEGIN SELECT RAISE(ABORT,'immutable stop total'); END;

CREATE TRIGGER guard_stop_drain BEFORE UPDATE OF state ON control_actions
WHEN NEW.state='drained'
BEGIN
    SELECT RAISE(ABORT,'incomplete stop') WHERE NEW.child_count!=(
        SELECT count(*) FROM control_children WHERE control_id=NEW.control_id
            AND stopped=1 AND closed=1 AND detached=1);
END;

-- Only an already reserved stop can replace the uncertain selection.
-- The matching stop control is inserted before this transaction commits.
CREATE TRIGGER guard_selection_interruption BEFORE UPDATE OF state ON control_actions
WHEN NEW.state='interrupted'
BEGIN
    SELECT RAISE(ABORT,'invalid selection interruption') WHERE OLD.state!='uncertain'
        OR OLD.superseded_epoch IS NOT NULL OR NOT EXISTS (
            SELECT 1 FROM content_layouts l JOIN selection_heads h USING(execution_id)
            JOIN executions x USING(execution_id) JOIN tasks t USING(task_id)
            JOIN outbox o ON o.execution_id=l.execution_id AND o.binding_id=l.binding_id
            JOIN recovery_barrier b ON b.store_epoch=OLD.issued_epoch
            WHERE l.execution_id=OLD.execution_id AND l.binding_id=OLD.binding_id
              AND h.pending_version=OLD.selection_version AND t.desired='removed'
              AND o.kind='stop' AND o.state='dispatching' AND b.verified=1);
END;

-- A different readback target must always receive a fresh action key.
CREATE TRIGGER immutable_control_identity BEFORE UPDATE ON control_actions
WHEN OLD.state IN ('unpublished','interrupted') OR (NEW.state='unpublished' AND OLD.state!='dispatching')
     OR OLD.control_id!=NEW.control_id OR OLD.kind!=NEW.kind OR OLD.issued_epoch!=NEW.issued_epoch
     OR OLD.execution_id!=NEW.execution_id OR OLD.binding_id!=NEW.binding_id
     OR OLD.manifest_id IS NOT NEW.manifest_id OR OLD.selection_version IS NOT NEW.selection_version
     OR OLD.stop_attempt IS NOT NEW.stop_attempt OR OLD.legacy_stop_attempt IS NOT NEW.legacy_stop_attempt
BEGIN SELECT RAISE(ABORT,'immutable control identity'); END;
