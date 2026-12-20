-- A stop seals one set in lifetime order. Slots survive independently of
-- page boundaries so a later inspection can use a different byte budget.
ALTER TABLE control_children RENAME TO v5_control_children;
CREATE TABLE control_children (
    control_id INTEGER NOT NULL REFERENCES control_actions,
    lifetime INTEGER NOT NULL CHECK (lifetime > 0),
    native_id INTEGER NOT NULL CHECK (native_id > 0),
    stopped INTEGER NOT NULL CHECK (stopped IN (0,1)),
    closed INTEGER NOT NULL CHECK (closed IN (0,1)),
    detached INTEGER NOT NULL CHECK (detached IN (0,1)),
    slot INTEGER NOT NULL CHECK (slot >= 0 AND slot < lifetime),
    PRIMARY KEY (control_id,lifetime),
    UNIQUE (control_id,native_id),
    UNIQUE (control_id,slot)
) STRICT;

-- v5 submitted every child together. The preflight rejects a missing
-- member before assigning these zero-based positions.
INSERT INTO control_children(control_id,lifetime,native_id,stopped,closed,detached,slot)
SELECT control_id,lifetime,native_id,stopped,closed,detached,
       row_number() OVER (PARTITION BY control_id ORDER BY lifetime) - 1
FROM v5_control_children;
DROP TABLE v5_control_children;

CREATE TRIGGER immutable_stop_total BEFORE UPDATE OF child_count ON control_actions
WHEN OLD.child_count IS NOT NULL AND OLD.child_count IS NOT NEW.child_count
BEGIN SELECT RAISE(ABORT,'immutable stop total'); END;

CREATE TRIGGER guard_stop_slot BEFORE INSERT ON control_children
BEGIN
    SELECT RAISE(ABORT,'child outside sealed stop') WHERE NOT EXISTS (
        SELECT 1 FROM control_actions WHERE control_id=NEW.control_id
          AND state='stopping' AND NEW.slot<child_count
          AND NEW.lifetime-NEW.slot<=9223372036854775807-(child_count-1));
END;

CREATE TRIGGER guard_stop_progress BEFORE UPDATE ON control_children
WHEN NEW.control_id!=OLD.control_id OR NEW.slot!=OLD.slot OR NEW.lifetime!=OLD.lifetime
     OR NEW.native_id!=OLD.native_id OR NEW.stopped<OLD.stopped
     OR NEW.closed<OLD.closed OR NEW.detached<OLD.detached
BEGIN SELECT RAISE(ABORT,'child identity or progress changed'); END;

CREATE TRIGGER protect_stop_child BEFORE DELETE ON control_children
BEGIN SELECT RAISE(ABORT,'sealed child cannot be removed'); END;

CREATE TRIGGER guard_stop_drain BEFORE UPDATE OF state ON control_actions
WHEN NEW.state='drained'
BEGIN
    SELECT RAISE(ABORT,'incomplete stop') WHERE NEW.child_count!=(
        SELECT count(*) FROM control_children WHERE control_id=NEW.control_id
            AND stopped=1 AND closed=1 AND detached=1);
END;
