PRAGMA defer_foreign_keys = ON;
CREATE TEMP TABLE prior_operations AS SELECT * FROM operations;
CREATE TEMP TABLE prior_operation_sequence AS SELECT seq FROM sqlite_sequence WHERE name='operations';
DROP TABLE operations;
CREATE TABLE operations (
    operation_id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (operation_id > 0),
    task_id INTEGER NOT NULL REFERENCES tasks,
    principal_id INTEGER NOT NULL REFERENCES principals,
    kind TEXT NOT NULL CHECK (kind IN ('create','remove','pause','resume','select','recheck')),
    UNIQUE (operation_id, task_id, principal_id)
) STRICT;
INSERT INTO operations SELECT * FROM prior_operations;
UPDATE sqlite_sequence SET seq=max(seq,(SELECT seq FROM prior_operation_sequence))
WHERE name='operations' AND EXISTS (SELECT 1 FROM prior_operation_sequence);
DROP TABLE temp.prior_operations;
DROP TABLE temp.prior_operation_sequence;
CREATE UNIQUE INDEX one_create_and_remove ON operations(task_id,kind) WHERE kind IN ('create','remove');
CREATE INDEX created_by_principal ON operations(principal_id,task_id) WHERE kind='create';

CREATE INDEX prior_selection_intent ON operations(task_id,operation_id) WHERE kind IN ('pause','resume');

-- A request is distinct from both the user's choice and a resume. Its
-- original receipt and final disposition survive pruning and handoff.
ALTER TABLE tasks ADD COLUMN recheck TEXT NOT NULL DEFAULT 'idle'
    CHECK(recheck IN ('idle','retiring','queued','scanning'))
    CHECK(recheck='idle' OR desired!='removed');
ALTER TABLE tasks ADD COLUMN check_commands INTEGER NOT NULL DEFAULT 0
    CHECK(check_commands>=0 AND check_commands<control_version);
ALTER TABLE tasks ADD COLUMN check_changes INTEGER NOT NULL DEFAULT 0
    CHECK(check_changes>=0 AND check_changes<revision);
ALTER TABLE events ADD COLUMN recheck_requested INTEGER NOT NULL DEFAULT 0
    CHECK(recheck_requested IN (0,1) AND (desired!='removed' OR recheck_requested=0))
    CHECK(kind NOT IN ('recheck','replace_missing') OR recheck_requested=1)
    CHECK(kind!='rechecked' OR recheck_requested=0);
ALTER TABLE attempts ADD COLUMN check_intent TEXT CHECK(check_intent IN ('run','paused'));
-- A cancelled grant still requires a full scan after a proven absence
-- and ordinary retry. Never search an unbounded list of deliveries.
CREATE INDEX dispatched_checks ON attempts(execution_id,attempt) WHERE check_intent IS NOT NULL;

CREATE TABLE recheck_requests (
    task_id INTEGER NOT NULL REFERENCES tasks,
    control_version INTEGER NOT NULL CHECK(control_version>1),
    operation_id INTEGER NOT NULL UNIQUE REFERENCES operations,
    execution_id INTEGER NOT NULL REFERENCES executions,
    finished_seq INTEGER UNIQUE CHECK(finished_seq>0),
    PRIMARY KEY(task_id,control_version)
) STRICT;
CREATE UNIQUE INDEX one_pending_recheck ON recheck_requests(task_id) WHERE finished_seq IS NULL;

CREATE TRIGGER guard_recheck BEFORE INSERT ON recheck_requests
WHEN NEW.finished_seq IS NOT NULL OR NOT EXISTS (
    SELECT 1 FROM tasks t JOIN executions x USING(task_id)
    JOIN claims c USING(task_id,execution_id) JOIN task_metainfo m USING(task_id)
    JOIN operations o USING(task_id) JOIN receipts r USING(operation_id,task_id,principal_id)
    JOIN store_meta s ON s.store_epoch=r.store_epoch
    JOIN recovery_barrier b ON b.store_epoch=s.store_epoch AND b.verified=1
    WHERE t.task_id=NEW.task_id AND o.operation_id=NEW.operation_id AND o.kind='recheck'
      AND t.recheck IN ('retiring','queued') AND t.frozen_after_restore=0 AND t.released=0
      AND t.control_version=NEW.control_version AND r.control_version=NEW.control_version
      AND x.execution_id=NEW.execution_id AND x.active=1 AND m.envelope IS NOT NULL
      AND t.revision=r.revision AND t.updated_seq=r.seq)
BEGIN SELECT RAISE(ABORT,'invalid recheck request'); END;

CREATE TRIGGER protect_recheck BEFORE UPDATE ON recheck_requests
WHEN NEW.task_id!=OLD.task_id OR NEW.control_version!=OLD.control_version
  OR NEW.operation_id!=OLD.operation_id OR NEW.execution_id!=OLD.execution_id
  OR OLD.finished_seq IS NOT NULL OR NEW.finished_seq IS NULL
  OR NOT EXISTS (SELECT 1 FROM tasks t JOIN event_cursor w ON w.singleton=1
      WHERE t.task_id=NEW.task_id AND t.updated_seq=NEW.finished_seq AND t.recheck='idle'
        AND w.high_water=NEW.finished_seq AND w.retained_after<NEW.finished_seq
        AND NOT EXISTS(SELECT 1 FROM events WHERE seq=NEW.finished_seq))
BEGIN SELECT RAISE(ABORT,'invalid recheck result'); END;
CREATE TRIGGER keep_recheck BEFORE DELETE ON recheck_requests
BEGIN SELECT RAISE(ABORT,'immutable recheck request'); END;

CREATE TRIGGER protect_check_intent BEFORE UPDATE OF check_intent ON attempts
WHEN NEW.check_intent IS NOT OLD.check_intent
BEGIN SELECT RAISE(ABORT,'immutable check intent'); END;
CREATE TRIGGER guard_check_intent BEFORE INSERT ON attempts
WHEN NEW.check_intent IS NOT NULL AND NOT EXISTS(
    SELECT 1 FROM tasks t JOIN executions x USING(task_id)
    JOIN recheck_requests r USING(task_id,control_version) JOIN receipts a USING(operation_id,task_id,control_version)
    WHERE x.execution_id=NEW.execution_id AND x.active=1 AND t.desired=NEW.check_intent
      AND t.recheck='scanning' AND r.finished_seq IS NULL AND a.revision<NEW.dispatch_revision)
BEGIN SELECT RAISE(ABORT,'unrequested check'); END;

DROP TRIGGER guard_create_attempt;
CREATE TRIGGER guard_create_attempt BEFORE INSERT ON attempts
WHEN (SELECT kind FROM outbox WHERE effect_id=NEW.effect_id)='create'
BEGIN
    SELECT RAISE(ABORT,'invalid create attempt')
    WHERE NOT EXISTS (
        SELECT 1 FROM outbox o
        JOIN executions x USING(execution_id)
        JOIN tasks t USING(task_id)
        JOIN claims c USING(execution_id,task_id,output_id)
        LEFT JOIN attempts a ON a.execution_id=x.execution_id AND a.attempt=o.last_attempt
        WHERE o.effect_id=NEW.effect_id AND x.active=1 AND o.state='ready'
          AND NEW.ordinal=coalesce(a.ordinal,0)+1
          AND NOT EXISTS (SELECT 1 FROM quarantines WHERE execution_id=x.execution_id)
          AND ((NEW.check_intent='paused' AND t.desired='paused'
                    AND (x.generation=1 OR (NEW.restart_intent='paused' AND EXISTS (
                        SELECT 1 FROM retirements WHERE execution_id=x.execution_id))))
            OR (x.generation=1 AND t.desired='run')
            OR (t.desired='run' AND NEW.restart_intent='run' AND EXISTS (
                    SELECT 1 FROM retirements WHERE execution_id=x.execution_id))
            OR (x.generation>1 AND NEW.restart_intent=t.desired
                AND NEW.attempt=coalesce(o.last_attempt,0)+1
                AND (o.last_attempt IS NULL OR EXISTS (
                    SELECT 1 FROM evidence e WHERE e.execution_id=x.execution_id
                    AND e.attempt=o.last_attempt AND e.source='projection' AND e.kind='not_applied'
                )) AND EXISTS (
                    SELECT 1 FROM restart_sources s JOIN store_meta m ON m.store_epoch=s.issued_epoch
                     WHERE s.execution_id=x.execution_id
                )))
    ) OR NEW.attempt<=coalesce((
        SELECT max(attempt) FROM attempts WHERE execution_id=NEW.execution_id
    ),0);
END;
