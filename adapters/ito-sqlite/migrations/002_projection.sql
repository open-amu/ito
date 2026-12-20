-- One database per profile. A claim is the exclusive synthetic E1 output key.
CREATE TABLE tasks (
    task_id INTEGER PRIMARY KEY CHECK (task_id > 0),
    source_id INTEGER NOT NULL CHECK (source_id > 0),
    output_id INTEGER NOT NULL CHECK (output_id > 0),
    desired TEXT NOT NULL CHECK (desired IN ('run','removed')),
    control_version INTEGER NOT NULL CHECK (control_version > 0 AND (desired = 'run' OR control_version > 1)),
    revision INTEGER NOT NULL CHECK (revision >= control_version),
    updated_seq INTEGER NOT NULL UNIQUE CHECK (updated_seq > 0),
    UNIQUE (task_id, output_id)
) STRICT;

CREATE TABLE executions (
    execution_id INTEGER PRIMARY KEY CHECK (execution_id > 0),
    task_id INTEGER NOT NULL REFERENCES tasks,
    generation INTEGER NOT NULL CHECK (generation > 0),
    instance_id INTEGER NOT NULL CHECK (instance_id > 0),
    instance_epoch INTEGER NOT NULL CHECK (instance_epoch > 0),
    active INTEGER NOT NULL CHECK (active IN (0,1)),
    UNIQUE (task_id, generation),
    UNIQUE (execution_id, task_id),
    UNIQUE (execution_id, generation, instance_id, instance_epoch)
) STRICT;
CREATE UNIQUE INDEX one_active_execution ON executions(task_id) WHERE active = 1;

CREATE TABLE claims (
    output_id INTEGER PRIMARY KEY CHECK (output_id > 0),
    task_id INTEGER NOT NULL,
    execution_id INTEGER NOT NULL UNIQUE,
    FOREIGN KEY (task_id, output_id) REFERENCES tasks(task_id, output_id),
    FOREIGN KEY (execution_id, task_id) REFERENCES executions(execution_id, task_id)
) STRICT;

-- A stop targets an existing binding lifetime. A create only has a binding
-- once confirmed as applied. SQLite CHECK accepts NULL, so test tags with IS.
CREATE TABLE outbox (
    effect_id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (effect_id > 0),
    execution_id INTEGER NOT NULL REFERENCES executions,
    kind TEXT NOT NULL CHECK (kind IN ('create','stop')),
    state TEXT NOT NULL CHECK (state IN ('ready','dispatching','uncertain','confirmed','superseded')),
    result TEXT CHECK (result IN ('applied','rejected')),
    binding_id INTEGER,
    rejection_code INTEGER CHECK (rejection_code > 0),
    last_attempt INTEGER CHECK (last_attempt > 0),
    due_at INTEGER NOT NULL DEFAULT 0 CHECK (due_at >= 0),
    priority INTEGER NOT NULL DEFAULT 0,
    UNIQUE (execution_id, effect_id),
    FOREIGN KEY (execution_id, binding_id) REFERENCES bindings(execution_id, binding_id),
    FOREIGN KEY (execution_id, last_attempt, effect_id) REFERENCES attempts(execution_id, attempt, effect_id),
    CHECK (state IN ('ready','superseded') OR last_attempt IS NOT NULL),
    CHECK ((state = 'confirmed') = (result IS NOT NULL)),
    CHECK ((result IS 'rejected') = (rejection_code IS NOT NULL)),
    CHECK ((kind = 'stop' OR result IS 'applied') = (binding_id IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX one_create ON outbox(execution_id) WHERE kind = 'create';
CREATE UNIQUE INDEX one_stop ON outbox(execution_id, binding_id) WHERE kind = 'stop';
CREATE INDEX due_effects ON outbox(state, due_at, priority, effect_id);

CREATE TABLE attempts (
    execution_id INTEGER NOT NULL,
    attempt INTEGER NOT NULL CHECK (attempt > 0),
    effect_id INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    instance_id INTEGER NOT NULL,
    instance_epoch INTEGER NOT NULL,
    ordinal INTEGER NOT NULL CHECK (ordinal BETWEEN 1 AND attempt),
    was_uncertain INTEGER NOT NULL DEFAULT 0 CHECK (was_uncertain IN (0,1)),
    PRIMARY KEY (execution_id, attempt),
    UNIQUE (execution_id, attempt, effect_id),
    UNIQUE (execution_id, attempt, instance_id, instance_epoch),
    FOREIGN KEY (execution_id, effect_id) REFERENCES outbox(execution_id, effect_id),
    FOREIGN KEY (execution_id, generation, instance_id, instance_epoch)
        REFERENCES executions(execution_id, generation, instance_id, instance_epoch)
) STRICT;

-- Native identifiers may be reused after retirement. A verified lifetime
-- remains addressable forever, even if no native identifier was exposed.
CREATE TABLE bindings (
    binding_id INTEGER PRIMARY KEY CHECK (binding_id > 0),
    execution_id INTEGER NOT NULL,
    attempt INTEGER NOT NULL,
    instance_id INTEGER NOT NULL,
    instance_epoch INTEGER NOT NULL,
    native_id TEXT,
    active INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0,1)),
    UNIQUE (execution_id, binding_id),
    UNIQUE (execution_id, attempt, binding_id),
    FOREIGN KEY (execution_id, attempt, instance_id, instance_epoch)
        REFERENCES attempts(execution_id, attempt, instance_id, instance_epoch)
) STRICT;
CREATE UNIQUE INDEX active_native ON bindings(instance_id, instance_epoch, native_id) WHERE active = 1;

CREATE TABLE evidence (
    evidence_id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (evidence_id > 0),
    execution_id INTEGER NOT NULL,
    attempt INTEGER NOT NULL,
    source TEXT NOT NULL CHECK (source IN ('projection','inventory')),
    source_id INTEGER NOT NULL CHECK (source_id > 0),
    kind TEXT NOT NULL CHECK (kind IN ('bound','rejected','not_applied','no_progress')),
    binding_id INTEGER,
    rejection_code INTEGER CHECK (rejection_code > 0),
    proof TEXT CHECK (proof IN ('complete_inventory','idempotency_record')),
    UNIQUE (execution_id, attempt, source, source_id),
    UNIQUE (execution_id, attempt, evidence_id),
    FOREIGN KEY (execution_id, attempt) REFERENCES attempts(execution_id, attempt),
    FOREIGN KEY (execution_id, attempt, binding_id) REFERENCES bindings(execution_id, attempt, binding_id),
    CHECK ((kind = 'bound') = (binding_id IS NOT NULL)),
    CHECK ((kind = 'rejected') = (rejection_code IS NOT NULL)),
    CHECK ((kind = 'not_applied') = (proof IS NOT NULL)),
    CHECK ((kind = 'no_progress') = (source = 'inventory'))
) STRICT;
CREATE UNIQUE INDEX one_binding_fact ON evidence(execution_id, attempt, binding_id);
CREATE INDEX projection_facts ON evidence(execution_id, attempt, evidence_id) WHERE source = 'projection';

CREATE TABLE quarantines (
    execution_id INTEGER NOT NULL,
    attempt INTEGER NOT NULL,
    recorded_id INTEGER NOT NULL,
    observed_id INTEGER NOT NULL CHECK (observed_id > recorded_id),
    PRIMARY KEY (execution_id, attempt),
    FOREIGN KEY (execution_id, attempt, recorded_id) REFERENCES evidence(execution_id, attempt, evidence_id),
    FOREIGN KEY (execution_id, attempt, observed_id) REFERENCES evidence(execution_id, attempt, evidence_id)
) STRICT;

CREATE TABLE inventories (
    execution_id INTEGER NOT NULL,
    attempt INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending','suspended','cancelled')),
    revision INTEGER NOT NULL CHECK (revision > 0),
    lease INTEGER NOT NULL DEFAULT 0 CHECK (lease >= 0),
    claimed INTEGER NOT NULL DEFAULT 0 CHECK (claimed IN (0,1)),
    PRIMARY KEY (execution_id, attempt),
    FOREIGN KEY (execution_id, attempt) REFERENCES attempts(execution_id, attempt),
    CHECK (claimed = 0 OR (status = 'pending' AND lease > 0))
) STRICT;
-- Pending work stays cheap to refresh as retired attempts accumulate.
CREATE INDEX pending_inventory ON inventories(execution_id, revision) WHERE status = 'pending';
CREATE INDEX claimed_inventory ON inventories(execution_id) WHERE claimed = 1;

-- Attempt numbers never reset on a retry. A retained 'ready' result from
-- before quarantine must not be mistaken for permission to create a writer.
CREATE TRIGGER guard_create_attempt BEFORE INSERT ON attempts
WHEN (SELECT kind FROM outbox WHERE effect_id = NEW.effect_id) = 'create'
BEGIN
    SELECT RAISE(ABORT, 'invalid create attempt')
    WHERE NOT EXISTS (
        SELECT 1 FROM outbox o
        JOIN executions x USING (execution_id)
        JOIN tasks t USING (task_id)
        JOIN claims c USING (execution_id, task_id, output_id)
        LEFT JOIN attempts a ON a.execution_id=x.execution_id AND a.attempt=o.last_attempt
        WHERE o.effect_id = NEW.effect_id AND x.active = 1
          AND o.state = 'ready' AND t.desired = 'run'
          AND NEW.ordinal = COALESCE(a.ordinal, 0) + 1
          AND NOT EXISTS (SELECT 1 FROM quarantines WHERE execution_id = x.execution_id)
    ) OR NEW.attempt <= COALESCE((
        SELECT max(attempt) FROM attempts WHERE execution_id = NEW.execution_id
    ), 0);
END;

CREATE TRIGGER guard_dispatch BEFORE UPDATE OF state ON outbox
WHEN NEW.kind = 'create' AND NEW.state = 'dispatching'
BEGIN
    SELECT RAISE(ABORT, 'missing fresh delivery')
    WHERE OLD.state != 'ready' OR NEW.last_attempt <= COALESCE(OLD.last_attempt, 0)
       OR EXISTS (SELECT 1 FROM quarantines WHERE execution_id = NEW.execution_id);
END;

CREATE TRIGGER guard_result BEFORE UPDATE OF state, binding_id, rejection_code ON outbox
WHEN NEW.kind = 'create' AND NEW.state = 'confirmed'
BEGIN
    SELECT RAISE(ABORT, 'create result lacks evidence')
    WHERE NOT EXISTS (
        SELECT 1 FROM evidence WHERE execution_id = NEW.execution_id AND attempt = NEW.last_attempt
          AND kind IN ('bound','rejected') AND binding_id IS NEW.binding_id
          AND rejection_code IS NEW.rejection_code
    );
END;

-- Proof authorizes retiring exactly one uncertain create. An already retired
-- delivery remains associated when removal later supersedes the pending retry.
CREATE TRIGGER guard_retry BEFORE UPDATE OF state, last_attempt ON outbox
WHEN OLD.kind = 'create' AND NEW.state IN ('ready','superseded') AND OLD.last_attempt IS NOT NULL
BEGIN
    SELECT RAISE(ABORT, 'cannot retire outstanding create')
    WHERE OLD.state NOT IN ('uncertain','ready') OR NEW.last_attempt IS NOT OLD.last_attempt
       OR NOT EXISTS (
          SELECT 1 FROM evidence WHERE execution_id = OLD.execution_id
            AND attempt = OLD.last_attempt AND kind = 'not_applied'
       );
END;

CREATE TRIGGER guard_absence BEFORE INSERT ON evidence
WHEN NEW.kind = 'not_applied' AND NOT EXISTS (
    SELECT 1 FROM evidence WHERE execution_id = NEW.execution_id
      AND attempt = NEW.attempt AND source = 'projection'
)
BEGIN
    SELECT RAISE(ABORT, 'unverified non-execution')
    WHERE NOT EXISTS (
        SELECT 1 FROM outbox WHERE execution_id = NEW.execution_id
          AND kind = 'create' AND state = 'uncertain' AND last_attempt = NEW.attempt
    );
END;

CREATE TRIGGER guard_quarantine BEFORE INSERT ON quarantines
BEGIN
    SELECT RAISE(ABORT, 'no writer conflict')
    WHERE NOT EXISTS (
        SELECT 1 FROM evidence a, evidence b
        WHERE a.evidence_id = NEW.recorded_id AND b.evidence_id = NEW.observed_id
          AND a.source = 'projection' AND b.source = 'projection'
          AND a.binding_id IS NOT b.binding_id
    );
END;
