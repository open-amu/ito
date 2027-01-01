-- NULL is reserved for closure. 4294967295 means unlimited in one
-- direction and sorts above every finite rate, preserving the ordering
-- of the overlap and task guards. Copy the original positive values,
-- both send slots and their exact sequence numbers before rearming guards.

CREATE TEMP TABLE previous_network_policy AS SELECT * FROM network_policy;
DROP TABLE network_policy;
CREATE TABLE network_policy (
    singleton        INTEGER PRIMARY KEY CHECK (singleton=1),
    store_epoch      INTEGER NOT NULL REFERENCES store_epochs,
    network_version  INTEGER NOT NULL DEFAULT 1 CHECK (network_version>0),
    capabilities     INTEGER NOT NULL DEFAULT 0 CHECK (capabilities BETWEEN 0 AND 32767),
    connection_limit INTEGER CHECK (connection_limit BETWEEN 0 AND 2147483647),
    download_limit   INTEGER CHECK (download_limit BETWEEN 1 AND 2147483647 OR download_limit=4294967295),
    upload_limit     INTEGER CHECK (upload_limit BETWEEN 1 AND 2147483647 OR upload_limit=4294967295),
    metered          INTEGER NOT NULL DEFAULT 0 CHECK (metered IN (0,1)),
    low_battery      INTEGER NOT NULL DEFAULT 0 CHECK (low_battery IN (0,1)),
    paused           INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0,1)),
    switching        INTEGER NOT NULL DEFAULT 0 CHECK (switching IN (0,1)),
    budget_shares INTEGER NOT NULL DEFAULT 1
        CHECK (budget_shares BETWEEN 1 AND 255 AND (capabilities!=0 OR budget_shares=1)),
    requested_connections INTEGER CHECK (requested_connections BETWEEN 1 AND 2147483647),
    CHECK (connection_limit<=requested_connections),
    CHECK ((capabilities=0) = (requested_connections IS NULL)),
    CHECK ((capabilities=0) = (connection_limit IS NULL)),
    CHECK ((capabilities=0) = (download_limit IS NULL)),
    CHECK ((capabilities=0) = (upload_limit IS NULL)),
    CHECK (network_version>2 OR (network_version=1) =
        (capabilities=0 AND metered=0 AND low_battery=0 AND paused=0 AND switching=0))
) STRICT;
INSERT INTO network_policy SELECT *,connection_limit FROM previous_network_policy;
DROP TABLE temp.previous_network_policy;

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
        (NEW.capabilities,NEW.connection_limit,NEW.requested_connections,NEW.download_limit,NEW.upload_limit,
         NEW.metered,NEW.low_battery,NEW.paused,NEW.switching,NEW.budget_shares) IS
        (OLD.capabilities,OLD.connection_limit,OLD.requested_connections,OLD.download_limit,OLD.upload_limit,
         OLD.metered,OLD.low_battery,OLD.paused,OLD.switching,OLD.budget_shares));
    SELECT RAISE(ABORT,'invalid policy reset')
    WHERE NEW.store_epoch!=OLD.store_epoch AND (
        NEW.network_version!=1 OR NOT EXISTS (
            SELECT 1 FROM store_epochs WHERE store_epoch=NEW.store_epoch
                AND previous_epoch=OLD.store_epoch AND reason='restored'));
END;
CREATE TRIGGER reset_network_publication AFTER UPDATE OF store_epoch ON network_policy
WHEN NEW.store_epoch!=OLD.store_epoch
BEGIN
    UPDATE network_publication SET store_epoch=NEW.store_epoch,published=NULL;
END;

CREATE TEMP TABLE previous_network_sessions AS SELECT * FROM network_sessions;
DROP TABLE network_sessions;
CREATE TABLE network_sessions (
    binding_id INTEGER NOT NULL REFERENCES bindings,
    slot TEXT NOT NULL CHECK (slot IN ('origin','latest')),
    store_epoch INTEGER NOT NULL REFERENCES store_epochs,
    sequence INTEGER NOT NULL CHECK (sequence>0),
    phase TEXT NOT NULL CHECK (phase IN ('pending','confirmed','unverified')),
    task_revision INTEGER NOT NULL CHECK (task_revision>=control_version),
    control_version INTEGER NOT NULL CHECK (control_version>0),
    network_version INTEGER NOT NULL CHECK (network_version>0),
    capabilities INTEGER NOT NULL CHECK (capabilities BETWEEN 0 AND 32767),
    connection_limit INTEGER CHECK (connection_limit BETWEEN 0 AND 2147483647),
    download_limit INTEGER CHECK (download_limit BETWEEN 1 AND 2147483647 OR download_limit=4294967295),
    upload_limit INTEGER CHECK (upload_limit BETWEEN 1 AND 2147483647 OR upload_limit=4294967295),
    metered INTEGER NOT NULL CHECK (metered IN (0,1)),
    low_battery INTEGER NOT NULL CHECK (low_battery IN (0,1)),
    paused INTEGER NOT NULL CHECK (paused IN (0,1)),
    switching INTEGER NOT NULL CHECK (switching IN (0,1)),
    build_mask INTEGER NOT NULL CHECK (build_mask BETWEEN 0 AND 32767),
    driver_mask INTEGER NOT NULL CHECK (driver_mask BETWEEN 0 AND 32767),
    probe_mask INTEGER NOT NULL CHECK (probe_mask BETWEEN 0 AND 32767),
    source_mask INTEGER NOT NULL CHECK (source_mask BETWEEN 0 AND 32767),
    user_mask INTEGER NOT NULL CHECK (user_mask BETWEEN 0 AND 32767),
    privacy TEXT NOT NULL CHECK (privacy IN ('unknown','declared','public','private')),
    output_authorized INTEGER NOT NULL CHECK (output_authorized IN (0,1)),
    decision BLOB NOT NULL CHECK (length(decision)=15),
    target_mask INTEGER NOT NULL CHECK (target_mask>=0 AND (target_mask & capabilities)=target_mask),
    explicit_peers INTEGER NOT NULL CHECK (explicit_peers IN (0,1) AND (target_mask!=0 OR explicit_peers=0)),
    stage TEXT NOT NULL CHECK (stage IN ('prepare','activate')),
    prepared_sequence INTEGER CHECK (prepared_sequence>0 AND prepared_sequence<sequence),
    session_mask INTEGER NOT NULL CHECK (session_mask>=0 AND (session_mask & target_mask)=session_mask),
    session_connections INTEGER CHECK (session_connections BETWEEN 1 AND connection_limit),
    session_download INTEGER CHECK (session_download BETWEEN 1 AND download_limit AND
        (session_download<=2147483647 OR session_download=4294967295)),
    session_upload INTEGER CHECK (session_upload BETWEEN 1 AND upload_limit AND
        (session_upload<=2147483647 OR session_upload=4294967295)),
    overlap_mask INTEGER NOT NULL CHECK (overlap_mask>=0 AND (overlap_mask & session_mask)=overlap_mask),
    overlap_connections INTEGER CHECK (overlap_connections BETWEEN 1 AND session_connections),
    overlap_download INTEGER CHECK (overlap_download BETWEEN 1 AND session_download AND
        (overlap_download<=2147483647 OR overlap_download=4294967295)),
    overlap_upload INTEGER CHECK (overlap_upload BETWEEN 1 AND session_upload AND
        (overlap_upload<=2147483647 OR overlap_upload=4294967295)),
    budget_shares INTEGER NOT NULL DEFAULT 1
        CHECK (budget_shares BETWEEN 1 AND 255 AND (capabilities!=0 OR budget_shares=1))
        CHECK (session_mask=0 OR (
            session_connections<=max(1,connection_limit/budget_shares) AND
            (download_limit=4294967295 OR session_download<=max(1,download_limit/budget_shares)) AND
            (upload_limit=4294967295 OR session_upload<=max(1,upload_limit/budget_shares)))),
    requested_connections INTEGER CHECK (requested_connections BETWEEN 1 AND 2147483647),
    CHECK (connection_limit<=requested_connections),
    CHECK ((capabilities=0) = (requested_connections IS NULL)),
    CHECK ((capabilities=0) = (connection_limit IS NULL)),
    CHECK ((capabilities=0) = (download_limit IS NULL)),
    CHECK ((capabilities=0) = (upload_limit IS NULL)),
    PRIMARY KEY (binding_id,slot),
    CHECK (connection_limit!=0 OR target_mask=0),
    CHECK ((stage='activate') = (prepared_sequence IS NOT NULL)),
    CHECK (stage!='activate' OR (session_mask!=0 AND session_mask=target_mask AND
        (session_mask,session_connections,session_download,session_upload) IS NOT
        (overlap_mask,overlap_connections,overlap_download,overlap_upload))),
    CHECK ((session_mask=0) = (session_connections IS NULL)),
    CHECK ((session_mask=0) = (session_download IS NULL)),
    CHECK ((session_mask=0) = (session_upload IS NULL)),
    CHECK ((overlap_mask=0) = (overlap_connections IS NULL)),
    CHECK ((overlap_mask=0) = (overlap_download IS NULL)),
    CHECK ((overlap_mask=0) = (overlap_upload IS NULL)),
    CHECK (phase!='unverified' OR overlap_mask=0),
    CHECK (stage!='prepare' OR (phase!='pending' AND overlap_mask=0)
        OR (overlap_mask,overlap_connections,overlap_download,overlap_upload)
        IS (session_mask,session_connections,session_download,session_upload)),
    CHECK (slot='latest' OR (phase='pending' AND stage='prepare' AND session_mask=0))
) STRICT, WITHOUT ROWID;
INSERT INTO network_sessions SELECT *,connection_limit FROM previous_network_sessions;
DROP TABLE temp.previous_network_sessions;

CREATE UNIQUE INDEX network_order ON network_sessions(store_epoch,slot,sequence);
CREATE UNIQUE INDEX network_preparation ON network_sessions(store_epoch,prepared_sequence)
WHERE prepared_sequence IS NOT NULL;
CREATE TRIGGER confirm_network_session AFTER UPDATE OF phase ON network_sessions
WHEN NEW.phase='confirmed'
BEGIN
    UPDATE network_publication SET published=(SELECT last_issued FROM network_frontier)
    WHERE (SELECT settled FROM network_frontier);
END;

DROP VIEW tracker_budget_exceeded;
CREATE VIEW tracker_budget_exceeded AS
SELECT p.singleton FROM tracker_allocations a JOIN network_policy p USING(network_version)
GROUP BY p.singleton
HAVING sum(a.session_connections)>p.connection_limit
    OR (p.download_limit!=4294967295 AND sum(a.session_download)>p.download_limit)
    OR (p.upload_limit!=4294967295 AND sum(a.session_upload)>p.upload_limit);
-- Only activation widens a grant. A restriction must still be issuable
-- while an older, larger policy is being withdrawn.
CREATE TRIGGER guard_tracker_budget AFTER UPDATE ON network_sessions
WHEN NEW.phase='pending' AND NEW.stage='activate'
 AND EXISTS (SELECT 1 FROM tracker_budget_exceeded)
BEGIN SELECT RAISE(ABORT,'profile transport budget exceeded'); END;
