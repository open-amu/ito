-- A retired session grants no call. Keep the unsent successor's initial
-- intent independently of dispatch, checkpoint availability and event retention.
CREATE TABLE retirements (
    execution_id INTEGER PRIMARY KEY REFERENCES executions,
    origin INTEGER NOT NULL UNIQUE REFERENCES executions,
    revision INTEGER NOT NULL CHECK(revision>1),
    control_version INTEGER NOT NULL CHECK(control_version BETWEEN 1 AND revision),
    intent TEXT NOT NULL CHECK(intent IN ('run','paused')),
    event_seq INTEGER NOT NULL UNIQUE CHECK(event_seq>0),
    layout_execution INTEGER REFERENCES content_layouts,
    selection_execution INTEGER REFERENCES executions,
    manifest_id INTEGER CHECK(manifest_id>0),
    selection_version INTEGER CHECK(selection_version>0),
    meter_execution INTEGER REFERENCES executions,
    meter_serial INTEGER CHECK(meter_serial>0),
    FOREIGN KEY(selection_execution,manifest_id,selection_version)
        REFERENCES selections(execution_id,manifest_id,selection_version),
    CHECK(origin!=execution_id),
    CHECK((selection_execution IS NULL)=(manifest_id IS NULL)),
    CHECK((selection_execution IS NULL)=(selection_version IS NULL)),
    CHECK(selection_execution IS NULL OR selection_execution IS layout_execution),
    CHECK((meter_execution IS NULL)=(meter_serial IS NULL)),
    CHECK(meter_execution IS NULL OR meter_execution!=execution_id)
) STRICT;
CREATE TRIGGER protect_retirement_update BEFORE UPDATE ON retirements
BEGIN SELECT RAISE(ABORT,'immutable retirement'); END;
CREATE TRIGGER protect_retirement_delete BEFORE DELETE ON retirements
BEGIN SELECT RAISE(ABORT,'immutable retirement'); END;

-- A pending request takes precedence over an older readback. Until a
-- restarted create binds, the immutable restart still owns that selection.
CREATE VIEW retirement_inputs AS
SELECT x.execution_id AS origin,
       coalesce(l.execution_id,r.checkpoint_execution,p.layout_execution) AS layout_execution,
       CASE WHEN coalesce(h.pending_version,h.confirmed_version) IS NOT NULL THEN l.execution_id
            WHEN h.execution_id IS NULL THEN r.checkpoint_execution END AS selection_execution,
       CASE WHEN coalesce(h.pending_version,h.confirmed_version) IS NOT NULL THEN l.manifest_id
            WHEN h.execution_id IS NULL THEN r.manifest_id END AS manifest_id,
       CASE WHEN h.execution_id IS NULL THEN r.selection_version
            ELSE coalesce(h.pending_version,h.confirmed_version) END AS selection_version,
       coalesce(p.meter_execution,r.checkpoint_execution) AS prior_meter,
       coalesce(p.meter_serial,r.serial) AS prior_serial
  FROM executions x LEFT JOIN content_layouts l USING(execution_id)
  LEFT JOIN selection_heads h USING(execution_id) LEFT JOIN restarts r USING(execution_id)
  LEFT JOIN retirements p USING(execution_id);

CREATE VIEW execution_handoffs AS
SELECT execution_id,origin,manifest_id,checkpoint_execution AS selection_execution,selection_version
  FROM restarts
UNION ALL
SELECT execution_id,origin,manifest_id,selection_execution,selection_version FROM retirements;

CREATE VIEW retirement_links AS
SELECT r.execution_id,r.origin,r.meter_execution,r.meter_serial
  FROM retirements r JOIN retirement_inputs i USING(origin)
  JOIN executions x USING(execution_id) JOIN executions p ON p.execution_id=r.origin
  JOIN outbox o ON o.execution_id=r.origin AND o.kind='create'
 WHERE x.task_id=p.task_id AND p.active=0 AND x.instance_id=p.instance_id
   AND p.generation+1=x.generation AND p.instance_epoch<x.instance_epoch
   AND r.layout_execution IS i.layout_execution AND r.selection_execution IS i.selection_execution
   AND r.manifest_id IS i.manifest_id AND r.selection_version IS i.selection_version
   AND (r.meter_execution=r.origin OR
        (r.meter_execution IS i.prior_meter AND r.meter_serial IS i.prior_serial))
   AND NOT EXISTS (SELECT 1 FROM restarts WHERE origin=r.origin OR execution_id=r.execution_id)
   AND NOT EXISTS (SELECT 1 FROM bindings WHERE execution_id=r.origin AND active=1)
   AND NOT EXISTS (SELECT 1 FROM quarantines WHERE execution_id=r.origin)
   AND ((o.state='confirmed' AND o.result='applied' AND EXISTS (
        SELECT 1 FROM bindings WHERE execution_id=r.origin AND binding_id=o.binding_id
                                      AND attempt=o.last_attempt AND active=0))
     OR (o.state='uncertain' AND NOT EXISTS (SELECT 1 FROM bindings WHERE execution_id=r.origin)
         AND EXISTS (
          SELECT 1 FROM inventories i JOIN attempts a USING(execution_id,attempt)
           WHERE i.execution_id=r.origin AND i.attempt=o.last_attempt AND i.status='cancelled'
             AND i.claimed=0 AND a.was_uncertain=1 AND a.dispatch_revision IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM evidence WHERE execution_id=r.origin
                                AND attempt=o.last_attempt AND source='projection'))));

CREATE TRIGGER guard_retirement AFTER INSERT ON retirements
BEGIN
    SELECT RAISE(ABORT,'invalid retirement') WHERE NOT EXISTS (
        SELECT 1 FROM retirement_links r JOIN executions x USING(execution_id)
        JOIN tasks t USING(task_id) JOIN claims c ON c.execution_id=r.origin AND c.task_id=t.task_id
        JOIN store_meta m ON m.store_epoch=(x.execution_id >> 32)
        JOIN recovery_barrier b ON b.store_epoch=m.store_epoch
        WHERE r.execution_id=NEW.execution_id AND x.active=1 AND t.desired=NEW.intent
          AND t.revision=NEW.revision AND t.control_version=NEW.control_version
          AND t.updated_seq=NEW.event_seq AND t.frozen_after_restore=0 AND t.released=0
          AND b.verified=1 AND (t.checkpoint_serial IS NULL OR
               (r.meter_execution=r.origin AND r.meter_serial=t.checkpoint_serial))
          AND (r.meter_execution IS NULL OR EXISTS (
             SELECT 1 FROM checkpoints WHERE execution_id=r.meter_execution AND serial=r.meter_serial)));
END;

-- A metering baseline may survive without supplying any restart candidates.
DROP VIEW required_sources;
CREATE VIEW required_sources AS
SELECT r.execution_id,r.checkpoint_execution AS source,r.serial
  FROM restarts r JOIN executions x USING(execution_id)
 WHERE x.active=1 AND NOT EXISTS (SELECT 1 FROM checkpoints c WHERE c.execution_id=r.execution_id)
UNION ALL
SELECT r.execution_id,r.meter_execution AS source,r.meter_serial AS serial
  FROM retirements r JOIN executions x USING(execution_id)
 WHERE x.active=1 AND r.meter_execution IS NOT NULL
   AND NOT EXISTS (SELECT 1 FROM checkpoints c WHERE c.execution_id=r.execution_id);

DROP TRIGGER check_payload_source;
CREATE TRIGGER check_payload_source BEFORE INSERT ON payloads
WHEN NOT EXISTS (SELECT 1 FROM content_layouts WHERE execution_id=NEW.execution_id)
BEGIN
    SELECT RAISE(ABORT,'invalid inherited payload') WHERE NOT EXISTS (
        SELECT 1 FROM execution_handoffs r JOIN payloads p ON p.execution_id=r.origin
        WHERE r.execution_id=NEW.execution_id
          AND p.file_id=NEW.file_id AND p.file_token=NEW.file_token);
END;
DROP TRIGGER check_inherited_selection;
CREATE TRIGGER check_inherited_selection BEFORE INSERT ON selections
WHEN NEW.operation_id IS NULL
BEGIN
    SELECT RAISE(ABORT,'missing handoff') WHERE NEW.selection_version!=1 OR NOT EXISTS (
        SELECT 1 FROM execution_handoffs WHERE execution_id=NEW.execution_id AND manifest_id=NEW.manifest_id);
END;
DROP TRIGGER guard_preselection;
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
          AND ((x.generation=1 AND t.desired='run')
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

DROP TRIGGER advance_retention;
ALTER TABLE events RENAME TO v13_events;
CREATE TABLE events (
    seq INTEGER PRIMARY KEY CHECK (seq > 0),
    task_id INTEGER NOT NULL REFERENCES tasks,
    revision INTEGER NOT NULL CHECK (revision > 0),
    control_version INTEGER NOT NULL CHECK (control_version BETWEEN 1 AND revision),
    kind TEXT NOT NULL CHECK (kind IN ('create','remove','dispatch','uncertain','bound',
                         'rejected','not_applied','quarantine','historical_writer','restore_hold',
                         'pause','resume','paused','resumed','restore_verified','released',
                         'select','selection_confirmed','selection_rejected','checkpoint','restart','retire','sharing_configured','sharing_enable','sharing_disable')),
    desired TEXT NOT NULL CHECK (desired IN ('run','paused','removed')),
    creation TEXT NOT NULL CHECK (creation IN ('ready','dispatching','uncertain','bound',
                                                'rejected','superseded','quarantined')),
    frozen INTEGER NOT NULL CHECK (frozen IN (0,1)),
    paused INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0,1)),
    released INTEGER NOT NULL DEFAULT 0 CHECK (released IN (0,1) AND (released=0 OR desired='removed')),
    recorded_at INTEGER NOT NULL DEFAULT 0 CHECK (recorded_at>=0),
    manifest_id INTEGER CHECK (manifest_id > 0),
    latest_selection_version INTEGER CHECK (latest_selection_version > 0 AND latest_selection_version < control_version),
    selection_version INTEGER CHECK (selection_version > 0 AND selection_version <= latest_selection_version),
    rejected_version INTEGER CHECK (rejected_version > 0 AND rejected_version <= latest_selection_version),
    selection_status TEXT CHECK (selection_status IN ('pending','confirmed')),
    CHECK ((latest_selection_version IS NULL) = (manifest_id IS NULL)),
    CHECK (selection_version IS NULL OR manifest_id IS NOT NULL),
    CHECK ((kind='selection_rejected') = (rejected_version IS NOT NULL)),
    CHECK (rejected_version IS NULL OR (manifest_id IS NOT NULL AND
        (selection_version IS NULL OR (selection_status='confirmed' AND selection_version < rejected_version)))),
    CHECK ((selection_status IS NULL) = (selection_version IS NULL)),
    CHECK (kind != 'select' OR (selection_status IS 'pending' AND selection_version=latest_selection_version)),
    CHECK (kind != 'selection_confirmed' OR selection_status IS 'confirmed'),
    CHECK (creation != 'quarantined' OR frozen = 1),
    CHECK (kind NOT IN ('historical_writer','restore_hold','quarantine') OR frozen = 1),
    CHECK (kind != 'pause' OR desired = 'paused'),
    CHECK (kind != 'resume' OR desired = 'run'),
    CHECK (kind!='retire' OR (creation='ready' AND desired!='removed' AND frozen=0
        AND (latest_selection_version IS NULL OR (latest_selection_version=1 AND selection_status IS 'pending')))),
    UNIQUE (task_id, revision)
) STRICT;
INSERT INTO events SELECT * FROM v13_events;
DROP TABLE v13_events;
CREATE INDEX unstamped_events ON events(seq) WHERE recorded_at=0;
CREATE TRIGGER advance_retention AFTER DELETE ON events
BEGIN
    UPDATE event_cursor SET retained_after=max(retained_after,OLD.seq) WHERE singleton=1;
END;
