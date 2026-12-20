-- A pause belongs to a binding lifetime. Earlier formats have no
-- confirmed pauses to import, even if a writer has already been stopped.
ALTER TABLE bindings ADD COLUMN paused INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0,1));

-- Each control call is reserved before the driver sees it. The issuing
-- epoch distinguishes a delivery lost after backup from a later one.
CREATE TABLE control_actions (
    control_id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (control_id > 0),
    issued_epoch INTEGER NOT NULL REFERENCES store_epochs,
    execution_id INTEGER NOT NULL,
    binding_id INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('pause','resume','stop')),
    state TEXT NOT NULL CHECK (state IN
        ('dispatching','uncertain','not_applied','applied','stopping','drained')),
    stop_attempt INTEGER,
    child_count INTEGER CHECK (child_count > 0),
    legacy_stop_attempt INTEGER,
    legacy_rejection_code INTEGER,
    superseded_epoch INTEGER REFERENCES store_epochs,
    FOREIGN KEY (execution_id,binding_id) REFERENCES bindings(execution_id,binding_id),
    FOREIGN KEY (execution_id,stop_attempt) REFERENCES attempts(execution_id,attempt),
    UNIQUE (execution_id,stop_attempt),
    CHECK ((kind = 'stop') = (stop_attempt IS NOT NULL)),
    CHECK (state NOT IN ('drained','stopping') OR kind = 'stop'),
    CHECK (state != 'applied' OR kind != 'stop'),
    CHECK (child_count IS NULL OR state IN ('stopping','drained')),
    CHECK (state != 'drained' OR child_count IS NOT NULL),
    CHECK (legacy_stop_attempt IS NULL OR (kind='stop' AND legacy_stop_attempt=stop_attempt)),
    CHECK (legacy_rejection_code IS NULL OR
           (legacy_stop_attempt IS NOT NULL AND state='not_applied' AND legacy_rejection_code>0)),
    -- A later independent survey can supersede reversible controls. A
    -- stop still requires its complete child inventory.
    CHECK (superseded_epoch IS NULL OR
           (kind IN ('pause','resume') AND state='uncertain' AND superseded_epoch>issued_epoch))
) STRICT;
CREATE UNIQUE INDEX one_pending_control ON control_actions(binding_id)
    WHERE superseded_epoch IS NULL AND state IN ('dispatching','uncertain','stopping');
CREATE UNIQUE INDEX one_drained_control ON control_actions(binding_id) WHERE state='drained';

-- A complete inventory seals a nonempty set. A recycled native number
-- cannot substitute for a previously identified child lifetime.
CREATE TABLE control_children (
    control_id INTEGER NOT NULL REFERENCES control_actions,
    lifetime INTEGER NOT NULL CHECK (lifetime > 0),
    native_id INTEGER NOT NULL CHECK (native_id > 0),
    stopped INTEGER NOT NULL CHECK (stopped IN (0,1)),
    closed INTEGER NOT NULL CHECK (closed IN (0,1)),
    detached INTEGER NOT NULL CHECK (detached IN (0,1)),
    PRIMARY KEY (control_id,lifetime),
    UNIQUE (control_id,native_id)
) STRICT;

-- Uncorrelated notifications have no authority over any current task.
-- Store only normalized numeric identities and evidence, never driver text.
CREATE TABLE unmatched_controls (
    action_key TEXT NOT NULL,
    observation TEXT NOT NULL,
    PRIMARY KEY (action_key,observation)
) STRICT;

-- Pre-v5 stop calls were keyed by binding and attempt. Only the original
-- key can be inspected by the driver. An accepted stop still needs closure
-- evidence, so none of these deliveries can be imported as drained.
INSERT INTO control_actions (
    issued_epoch,execution_id,binding_id,kind,state,stop_attempt,
    legacy_stop_attempt,legacy_rejection_code
)
SELECT m.store_epoch,o.execution_id,o.binding_id,'stop',
       CASE o.result WHEN 'applied' THEN 'stopping'
                     WHEN 'rejected' THEN 'not_applied'
                     ELSE 'uncertain' END,
       o.last_attempt,o.last_attempt,o.rejection_code
FROM outbox o CROSS JOIN store_meta m
WHERE o.kind='stop' AND o.state<>'ready' AND o.last_attempt IS NOT NULL
ORDER BY o.effect_id;

-- Interrupted calls, even superseded deliveries with an attempt, must be
-- inspected before any new control is permitted.
UPDATE attempts SET was_uncertain=1 WHERE (execution_id,attempt) IN (
    SELECT execution_id,legacy_stop_attempt FROM control_actions
    WHERE legacy_stop_attempt IS NOT NULL AND state='uncertain'
);
UPDATE outbox SET state='uncertain' WHERE kind='stop' AND (execution_id,last_attempt) IN (
    SELECT execution_id,legacy_stop_attempt FROM control_actions
    WHERE legacy_stop_attempt IS NOT NULL AND state='uncertain'
);

-- A definite rejection or an unsent stop can be replanned against the
-- latest removal. Keep the previous attempt and refusal on its own action.
UPDATE outbox SET state='ready',result=NULL,rejection_code=NULL
WHERE kind='stop' AND (
    (state='superseded' AND last_attempt IS NULL)
    OR (execution_id,last_attempt) IN (
        SELECT execution_id,legacy_stop_attempt FROM control_actions
        WHERE legacy_rejection_code IS NOT NULL
    )
);
