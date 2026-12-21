-- Host intent is scoped to this profile history. It never records the
-- physical state of a session or a permission to contact a particular peer.
CREATE TABLE network_policy (
    singleton        INTEGER PRIMARY KEY CHECK (singleton=1),
    store_epoch      INTEGER NOT NULL REFERENCES store_epochs,
    network_version  INTEGER NOT NULL DEFAULT 1 CHECK (network_version>0),
    -- Fixed NetworkCapability bit assignments. Reject unknown future flags.
    capabilities     INTEGER NOT NULL DEFAULT 0 CHECK (capabilities BETWEEN 0 AND 32767),
    connection_limit INTEGER CHECK (connection_limit BETWEEN 1 AND 2147483647),
    download_limit   INTEGER CHECK (download_limit BETWEEN 1 AND 2147483647),
    upload_limit     INTEGER CHECK (upload_limit BETWEEN 1 AND 2147483647),
    metered          INTEGER NOT NULL DEFAULT 0 CHECK (metered IN (0,1)),
    low_battery      INTEGER NOT NULL DEFAULT 0 CHECK (low_battery IN (0,1)),
    paused           INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0,1)),
    switching        INTEGER NOT NULL DEFAULT 0 CHECK (switching IN (0,1)),
    CHECK ((capabilities=0) = (connection_limit IS NULL)),
    CHECK ((capabilities=0) = (download_limit IS NULL)),
    CHECK ((capabilities=0) = (upload_limit IS NULL)),
    -- Version two must differ from the closed default at version one.
    CHECK (network_version>2 OR (network_version=1) =
        (capabilities=0 AND metered=0 AND low_battery=0 AND paused=0 AND switching=0))
) STRICT;
INSERT INTO network_policy(singleton,store_epoch) SELECT singleton,store_epoch FROM store_meta;

-- Reject REPLACE as well as DELETE. A policy can only advance in place.
CREATE TRIGGER preserve_network_policy BEFORE DELETE ON network_policy
BEGIN SELECT RAISE(ABORT,'required network policy'); END;
CREATE TRIGGER protect_network_policy BEFORE INSERT ON network_policy
BEGIN SELECT RAISE(ABORT,'duplicate network policy'); END;

CREATE TRIGGER guard_network_policy BEFORE UPDATE ON network_policy
BEGIN
    SELECT RAISE(ABORT,'wrong policy history')
    WHERE NOT EXISTS (SELECT 1 FROM store_meta WHERE store_epoch=NEW.store_epoch);
    SELECT RAISE(ABORT,'invalid policy advance')
    WHERE NEW.store_epoch=OLD.store_epoch AND (
        OLD.network_version=9223372036854775807 OR NEW.network_version!=OLD.network_version+1 OR
        (NEW.capabilities,NEW.connection_limit,NEW.download_limit,NEW.upload_limit,
         NEW.metered,NEW.low_battery,NEW.paused,NEW.switching) IS
        (OLD.capabilities,OLD.connection_limit,OLD.download_limit,OLD.upload_limit,
         OLD.metered,OLD.low_battery,OLD.paused,OLD.switching));
    -- Activating a backup must discard permissions that may have been revoked.
    SELECT RAISE(ABORT,'invalid policy reset')
    WHERE NEW.store_epoch!=OLD.store_epoch AND (
        NEW.network_version!=1 OR NOT EXISTS (
            SELECT 1 FROM store_epochs WHERE store_epoch=NEW.store_epoch
                AND previous_epoch=OLD.store_epoch AND reason='restored'));
END;
