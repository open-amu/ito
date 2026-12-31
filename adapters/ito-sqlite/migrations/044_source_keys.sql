-- Only the local vault holds key material. Overwriting the pending version
-- abandons an interrupted insertion without reusing its external slot.
CREATE TABLE source_keys (
    singleton INTEGER PRIMARY KEY CHECK (singleton=1) REFERENCES store_meta,
    store_epoch INTEGER NOT NULL REFERENCES store_epochs,
    active_version INTEGER CHECK (active_version>0),
    pending_version INTEGER CHECK (pending_version>0),
    digest BLOB NOT NULL CHECK (length(digest)=32),
    CHECK (pending_version IS NULL OR pending_version IS NOT active_version)
) STRICT;

CREATE TRIGGER guard_source_keys BEFORE INSERT ON source_keys
WHEN EXISTS (SELECT 1 FROM source_keys) OR NEW.active_version IS NOT NULL
  OR NEW.pending_version IS NOT NULL OR NEW.store_epoch IS NOT (SELECT store_epoch FROM store_meta)
BEGIN SELECT RAISE(ABORT,'invalid initial source keys'); END;

CREATE TRIGGER protect_source_keys BEFORE DELETE ON source_keys
BEGIN SELECT RAISE(ABORT,'permanent source key state'); END;

-- Only rotation can change the published slot. A restore preserves it
-- and discards any pending insertion from the previous history.
CREATE TRIGGER rotate_source_keys BEFORE UPDATE ON source_keys
WHEN NEW.store_epoch IS NOT (SELECT store_epoch FROM store_meta)
  OR NEW.digest IS OLD.digest
  OR NOT (
    (NEW.store_epoch=OLD.store_epoch AND (
      (NEW.active_version IS OLD.active_version AND NEW.pending_version IS NOT NULL
         AND NEW.pending_version IS NOT OLD.pending_version)
      OR (OLD.pending_version IS NOT NULL AND NEW.active_version IS OLD.pending_version
         AND NEW.pending_version IS NULL)))
    OR (NEW.pending_version IS NULL AND NEW.active_version IS OLD.active_version
      AND EXISTS (SELECT 1 FROM store_epochs WHERE store_epoch=NEW.store_epoch
                  AND previous_epoch=OLD.store_epoch))
  )
BEGIN SELECT RAISE(ABORT,'invalid source key transition'); END;
