-- One trusted layout per binding. Big-endian u64 piece width, followed by
-- u64 pairs in slot order (file ID or zero for padding, byte length).
CREATE TABLE content_layouts (
    execution_id INTEGER PRIMARY KEY REFERENCES file_manifests,
    binding_id INTEGER NOT NULL UNIQUE,
    manifest_id INTEGER NOT NULL CHECK(manifest_id>0),
    layout BLOB NOT NULL CHECK(length(layout) BETWEEN 24 AND 131080 AND length(layout)%16=8),
    FOREIGN KEY(execution_id,binding_id) REFERENCES bindings(execution_id,binding_id),
    UNIQUE(execution_id,manifest_id)
) STRICT;

-- History survives event retention and release for exact receipt replay.
CREATE TABLE selections (
    execution_id INTEGER NOT NULL,
    manifest_id INTEGER NOT NULL,
    selection_version INTEGER NOT NULL CHECK(selection_version>0),
    operation_id INTEGER NOT NULL UNIQUE REFERENCES operations,
    member_count INTEGER NOT NULL CHECK(member_count BETWEEN 1 AND 256),
    PRIMARY KEY(execution_id,selection_version),
    UNIQUE(execution_id,manifest_id,selection_version),
    FOREIGN KEY(execution_id,manifest_id) REFERENCES content_layouts(execution_id,manifest_id)
) STRICT;

-- selection_version is the highest issued command, even after rejection.
-- A restore can reopen an older confirmed version for a fresh readback.
CREATE TABLE selection_heads (
    execution_id INTEGER PRIMARY KEY,
    selection_version INTEGER NOT NULL CHECK(selection_version>0),
    pending_version INTEGER CHECK(pending_version BETWEEN 1 AND selection_version),
    confirmed_version INTEGER CHECK(confirmed_version BETWEEN 1 AND selection_version),
    confirmations INTEGER NOT NULL CHECK(confirmations>=0),
    rejections INTEGER NOT NULL CHECK(rejections BETWEEN 0 AND selection_version),
    CHECK(confirmations>=selection_version-rejections-(pending_version IS NOT NULL)),
    CHECK(rejections<=selection_version-(pending_version IS NOT NULL)-(confirmed_version IS NOT NULL)),
    CHECK(confirmed_version IS NULL OR confirmations>0),
    CHECK(pending_version IS NULL OR pending_version=selection_version OR confirmations>0),
    CHECK(pending_version IS NULL OR confirmed_version IS NULL OR
          (confirmed_version<pending_version AND pending_version=selection_version)),
    CHECK(rejections>0 OR coalesce(pending_version,confirmed_version,0)=selection_version),
    FOREIGN KEY(execution_id,selection_version) REFERENCES selections(execution_id,selection_version),
    FOREIGN KEY(execution_id,pending_version) REFERENCES selections(execution_id,selection_version),
    FOREIGN KEY(execution_id,confirmed_version) REFERENCES selections(execution_id,selection_version)
) STRICT;

-- Only an actual driver rejection has a control ID. A failed pin cannot
-- grant a send right. Unpublished grants never retire a selection version.
CREATE TABLE selection_rejections (
    execution_id INTEGER NOT NULL,
    selection_version INTEGER NOT NULL,
    issued_epoch INTEGER NOT NULL REFERENCES store_epochs,
    event_seq INTEGER NOT NULL UNIQUE CHECK(event_seq>0),
    reason TEXT NOT NULL CHECK(reason IN ('not_applied','pause_required','pin_failed')),
    control_id INTEGER UNIQUE REFERENCES control_actions,
    PRIMARY KEY(execution_id,selection_version),
    FOREIGN KEY(execution_id,selection_version) REFERENCES selections(execution_id,selection_version),
    CHECK((reason!='pin_failed')=(control_id IS NOT NULL))
) STRICT;

-- Changing priorities never changes an existing file's physical identity.
CREATE TABLE payloads (
    execution_id INTEGER NOT NULL REFERENCES content_layouts,
    file_id BLOB NOT NULL CHECK(length(file_id)=8 AND file_id!=zeroblob(8)),
    file_token BLOB NOT NULL CHECK(length(file_token)=16 AND file_token!=zeroblob(16)),
    PRIMARY KEY(execution_id,file_id),
    UNIQUE(execution_id,file_token)
) STRICT;

CREATE TABLE payload_claims (
    execution_id INTEGER NOT NULL REFERENCES claims(execution_id) ON DELETE CASCADE,
    file_token BLOB PRIMARY KEY,
    FOREIGN KEY(execution_id,file_token) REFERENCES payloads(execution_id,file_token)
) STRICT;
CREATE INDEX held_payloads ON payload_claims(execution_id);

CREATE TABLE selection_members (
    execution_id INTEGER NOT NULL,
    selection_version INTEGER NOT NULL,
    file_id BLOB NOT NULL,
    PRIMARY KEY(execution_id,selection_version,file_id),
    FOREIGN KEY(execution_id,selection_version) REFERENCES selections(execution_id,selection_version),
    FOREIGN KEY(execution_id,file_id) REFERENCES payloads(execution_id,file_id)
) STRICT;

CREATE TRIGGER protect_content_layouts_update BEFORE UPDATE ON content_layouts
BEGIN SELECT RAISE(ABORT,'immutable content_layouts'); END;
CREATE TRIGGER protect_content_layouts_delete BEFORE DELETE ON content_layouts
BEGIN SELECT RAISE(ABORT,'immutable content_layouts'); END;
CREATE TRIGGER protect_payloads_update BEFORE UPDATE ON payloads
BEGIN SELECT RAISE(ABORT,'immutable payloads'); END;
CREATE TRIGGER protect_payloads_delete BEFORE DELETE ON payloads
BEGIN SELECT RAISE(ABORT,'immutable payloads'); END;
CREATE TRIGGER protect_selections_update BEFORE UPDATE ON selections
BEGIN SELECT RAISE(ABORT,'immutable selections'); END;
CREATE TRIGGER protect_selections_delete BEFORE DELETE ON selections
BEGIN SELECT RAISE(ABORT,'immutable selections'); END;
CREATE TRIGGER protect_selection_rejections_update BEFORE UPDATE ON selection_rejections
BEGIN SELECT RAISE(ABORT,'immutable selection_rejections'); END;
CREATE TRIGGER protect_selection_rejections_delete BEFORE DELETE ON selection_rejections
BEGIN SELECT RAISE(ABORT,'immutable selection_rejections'); END;
CREATE TRIGGER check_selection_rejection BEFORE INSERT ON selection_rejections
BEGIN
    SELECT RAISE(ABORT,'invalid selection rejection') WHERE NOT EXISTS (
        SELECT 1 FROM selection_heads h JOIN store_meta m ON m.singleton=1
        WHERE h.execution_id=NEW.execution_id AND h.pending_version=NEW.selection_version
          AND m.store_epoch=NEW.issued_epoch);
END;
CREATE TRIGGER guard_selection_head BEFORE UPDATE ON selection_heads
WHEN NEW.execution_id!=OLD.execution_id
  OR NEW.selection_version NOT BETWEEN OLD.selection_version AND OLD.selection_version+1
  OR NEW.confirmations NOT BETWEEN OLD.confirmations AND OLD.confirmations+1
  OR NEW.rejections NOT BETWEEN OLD.rejections AND OLD.rejections+1
  OR EXISTS (SELECT 1 FROM selection_rejections r WHERE r.execution_id=NEW.execution_id
              AND r.selection_version IN (NEW.pending_version,NEW.confirmed_version))
BEGIN SELECT RAISE(ABORT,'invalid selection history'); END;
CREATE TRIGGER protect_selection_members_update BEFORE UPDATE ON selection_members
BEGIN SELECT RAISE(ABORT,'immutable selection_members'); END;
CREATE TRIGGER protect_selection_members_delete BEFORE DELETE ON selection_members
BEGIN SELECT RAISE(ABORT,'immutable selection_members'); END;
CREATE TRIGGER check_selection BEFORE INSERT ON selections
BEGIN
    SELECT RAISE(ABORT,'invalid selection version')
      WHERE NEW.selection_version != coalesce((SELECT selection_version+1 FROM selection_heads
            WHERE execution_id=NEW.execution_id AND pending_version IS NULL),1);
    SELECT RAISE(ABORT,'invalid selection operation') WHERE NOT EXISTS (
        SELECT 1 FROM operations JOIN executions USING(task_id)
        WHERE execution_id=NEW.execution_id AND operation_id=NEW.operation_id AND kind='select');
END;
CREATE TRIGGER check_selection_member BEFORE INSERT ON selection_members
BEGIN
    SELECT RAISE(ABORT,'sealed selection') WHERE EXISTS (
        SELECT 1 FROM selection_heads WHERE execution_id=NEW.execution_id
        AND selection_version>=NEW.selection_version);
END;
CREATE TRIGGER check_payload_claim BEFORE INSERT ON payload_claims
WHEN EXISTS (SELECT 1 FROM file_claims WHERE file_token=NEW.file_token)
BEGIN SELECT RAISE(ABORT,'overlapping payload'); END;
CREATE TRIGGER check_auxiliary_claim BEFORE INSERT ON file_claims
WHEN EXISTS (SELECT 1 FROM payload_claims WHERE file_token=NEW.file_token)
BEGIN SELECT RAISE(ABORT,'overlapping auxiliary'); END;
