-- Creation describes the latest attempt. Freezing applies to the whole task.
-- Distinguish the cause of the event from the resulting gate.
ALTER TABLE events RENAME TO prior_events;
CREATE TABLE events (
    seq INTEGER PRIMARY KEY CHECK (seq > 0),
    task_id INTEGER NOT NULL REFERENCES tasks,
    revision INTEGER NOT NULL CHECK (revision > 0),
    control_version INTEGER NOT NULL CHECK (control_version BETWEEN 1 AND revision),
    kind TEXT NOT NULL CHECK (kind IN ('create','remove','dispatch','uncertain',
                         'bound','rejected','not_applied','quarantine','historical_writer','restore_hold')),
    desired TEXT NOT NULL CHECK (desired IN ('run','removed')),
    creation TEXT NOT NULL CHECK (creation IN ('ready','dispatching','uncertain','bound',
                                                'rejected','superseded','quarantined')),
    frozen INTEGER NOT NULL CHECK (frozen IN (0,1)),
    CHECK (creation != 'quarantined' OR frozen = 1),
    CHECK (kind NOT IN ('historical_writer','restore_hold','quarantine') OR frozen = 1),
    UNIQUE (task_id, revision)
) STRICT;

-- A quarantined create cannot be retried. Bindings on an older create
-- therefore arrived after its successor was dispatched. The evidence keeps
-- each original event sequence even when retention has pruned that event.
WITH historical AS (
    SELECT x.task_id, e.source_id AS seq
    FROM quarantines q
    JOIN executions x USING (execution_id)
    JOIN outbox o USING (execution_id)
    JOIN evidence e USING (execution_id, attempt)
    WHERE o.kind='create' AND q.attempt < o.last_attempt
      AND e.source='projection' AND e.kind='bound'
), first_freeze AS (
    SELECT task_id, min(seq) AS seq FROM historical GROUP BY task_id
)
INSERT INTO events
SELECT p.seq,p.task_id,p.revision,p.control_version,
       CASE WHEN h.seq IS NOT NULL THEN 'historical_writer' ELSE p.kind END,
       p.desired,p.creation,
       p.creation='quarantined' OR (f.seq IS NOT NULL AND p.seq>=f.seq)
FROM prior_events p
LEFT JOIN historical h ON h.task_id=p.task_id AND h.seq=p.seq
LEFT JOIN first_freeze f ON f.task_id=p.task_id;
DROP TABLE prior_events;
