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
    FOREIGN KEY (execution_id,binding_id) REFERENCES bindings(execution_id,binding_id),
    FOREIGN KEY (execution_id,stop_attempt) REFERENCES attempts(execution_id,attempt),
    UNIQUE (execution_id,stop_attempt),
    CHECK ((kind = 'stop') = (stop_attempt IS NOT NULL)),
    CHECK (state NOT IN ('drained','stopping') OR kind = 'stop'),
    CHECK (state != 'applied' OR kind != 'stop'),
    CHECK (child_count IS NULL OR state IN ('stopping','drained')),
    CHECK (state != 'drained' OR child_count IS NOT NULL)
) STRICT;
CREATE UNIQUE INDEX one_pending_control ON control_actions(binding_id)
    WHERE state IN ('dispatching','uncertain','stopping');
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
