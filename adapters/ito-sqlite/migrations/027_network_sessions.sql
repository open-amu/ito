-- A writer can have one immutable selection snapshot and one outstanding
-- absolute setting. Policy versions alone cannot order changed source facts.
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
    connection_limit INTEGER CHECK (connection_limit BETWEEN 1 AND 2147483647),
    download_limit INTEGER CHECK (download_limit BETWEEN 1 AND 2147483647),
    upload_limit INTEGER CHECK (upload_limit BETWEEN 1 AND 2147483647),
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
    -- One explicit result per capability in stable bit order.
    decision BLOB NOT NULL CHECK (length(decision)=15),
    -- The policy preserves the host request. A session observes the lower
    -- physical ceiling independently checked against the shared build limit.
    session_connections INTEGER CHECK (
        session_connections IS NULL OR (connection_limit IS NOT NULL
          AND session_connections BETWEEN 1 AND connection_limit)),
    overlap_mask INTEGER NOT NULL CHECK (overlap_mask>=0 AND (overlap_mask & capabilities)=overlap_mask),
    overlap_connections INTEGER CHECK (overlap_connections BETWEEN 1 AND connection_limit),
    overlap_download INTEGER CHECK (overlap_download BETWEEN 1 AND download_limit),
    overlap_upload INTEGER CHECK (overlap_upload BETWEEN 1 AND upload_limit),

    PRIMARY KEY (binding_id,slot),
    CHECK ((capabilities=0) = (connection_limit IS NULL)),
    CHECK ((capabilities=0) = (download_limit IS NULL)),
    CHECK ((capabilities=0) = (upload_limit IS NULL)),
    CHECK ((overlap_mask=0) = (overlap_connections IS NULL)),
    CHECK ((overlap_mask=0) = (overlap_download IS NULL)),
    CHECK ((overlap_mask=0) = (overlap_upload IS NULL)),
    CHECK (phase!='unverified' OR overlap_mask=0),
    CHECK (slot='latest' OR (phase='pending' AND overlap_mask=0))
) STRICT, WITHOUT ROWID;

-- Keep the latest issuance across retired writers so serials cannot be reused.
CREATE UNIQUE INDEX network_order ON network_sessions(store_epoch,slot,sequence);
CREATE INDEX network_live ON bindings(binding_id) WHERE active=1;
CREATE TABLE network_publication (
    singleton INTEGER PRIMARY KEY CHECK (singleton=1),
    store_epoch INTEGER NOT NULL REFERENCES store_epochs,
    published INTEGER CHECK (published>0)
) STRICT;
INSERT INTO network_publication(singleton,store_epoch) SELECT singleton,store_epoch FROM store_meta;

-- Drive the barrier from the active set. A missing assignment (including
-- after backup activation) is never proof of a closed physical session.
CREATE VIEW network_frontier AS
SELECT p.store_epoch, p.network_version, g.published,
       (SELECT MAX(sequence) FROM network_sessions WHERE slot='latest'
        AND store_epoch=p.store_epoch) AS last_issued,
       NOT EXISTS (
           SELECT 1 FROM bindings b INDEXED BY network_live
           LEFT JOIN executions x ON x.execution_id=b.execution_id
           LEFT JOIN tasks t ON t.task_id=x.task_id
           LEFT JOIN network_sessions n ON n.binding_id=b.binding_id AND n.slot='latest'
               AND n.store_epoch=p.store_epoch
           WHERE b.active=1 AND (x.active IS NOT 1 OR n.phase IS NOT 'confirmed'
               OR n.control_version IS NOT t.control_version OR n.network_version!=p.network_version)
       ) AS settled
FROM network_policy p JOIN network_publication g USING(singleton,store_epoch);

CREATE TRIGGER issue_network_session BEFORE INSERT ON network_sessions
BEGIN
    SELECT RAISE(ABORT,'invalid initial network setting') WHERE NEW.phase!='pending'
        OR NEW.overlap_mask!=0 OR NOT EXISTS (
            SELECT 1 FROM network_frontier WHERE store_epoch=NEW.store_epoch
            AND network_version=NEW.network_version AND NEW.sequence=coalesce(last_issued,0)+1)
        OR EXISTS (SELECT 1 FROM network_sessions WHERE binding_id=NEW.binding_id AND slot=NEW.slot)
        OR NOT EXISTS (SELECT 1 FROM bindings WHERE binding_id=NEW.binding_id AND active=1);
END;

CREATE TRIGGER advance_network_session BEFORE UPDATE ON network_sessions
BEGIN
    SELECT RAISE(ABORT,'invalid network identity') WHERE
        OLD.slot!='latest' OR NEW.slot!=OLD.slot OR NEW.binding_id!=OLD.binding_id
        OR NEW.store_epoch!=OLD.store_epoch OR NEW.network_version<OLD.network_version
        OR NEW.task_revision<OLD.task_revision OR NEW.control_version<OLD.control_version
        OR (OLD.privacy='private' AND NEW.privacy!='private')
        OR NOT EXISTS (SELECT 1 FROM network_frontier WHERE store_epoch=NEW.store_epoch
                       AND network_version=NEW.network_version)
        OR NOT EXISTS (SELECT 1 FROM bindings WHERE binding_id=NEW.binding_id AND active=1);
    SELECT RAISE(ABORT,'invalid network sequence') WHERE NEW.phase='pending'
        AND NEW.sequence IS NOT (SELECT last_issued+1 FROM network_frontier);
    -- A readback keeps the issued action. Lost physical proof withdraws
    -- even a previously verified overlap until an exact reply arrives.
    SELECT RAISE(ABORT,'invalid network confirmation') WHERE NEW.phase='confirmed' AND (
        OLD.phase NOT IN ('pending','unverified') OR
        (NEW.overlap_mask,NEW.overlap_connections,NEW.overlap_download,NEW.overlap_upload)
        IS NOT (OLD.overlap_mask,OLD.overlap_connections,OLD.overlap_download,OLD.overlap_upload));
    SELECT RAISE(ABORT,'no prior network grant') WHERE NEW.phase='unverified'
        AND OLD.phase!='confirmed' AND (OLD.phase!='pending' OR OLD.overlap_mask=0);
    SELECT RAISE(ABORT,'readback changed network action') WHERE NEW.phase!='pending' AND
        (NEW.sequence, NEW.task_revision, NEW.control_version, NEW.network_version,
         NEW.capabilities, NEW.connection_limit, NEW.download_limit, NEW.upload_limit,
         NEW.metered, NEW.low_battery, NEW.paused, NEW.switching, NEW.build_mask,
         NEW.driver_mask, NEW.probe_mask, NEW.source_mask, NEW.user_mask, NEW.privacy,
         NEW.output_authorized, NEW.decision, NEW.session_connections)
        IS NOT
        (OLD.sequence, OLD.task_revision, OLD.control_version, OLD.network_version,
         OLD.capabilities, OLD.connection_limit, OLD.download_limit, OLD.upload_limit,
         OLD.metered, OLD.low_battery, OLD.paused, OLD.switching, OLD.build_mask,
         OLD.driver_mask, OLD.probe_mask, OLD.source_mask, OLD.user_mask, OLD.privacy,
         OLD.output_authorized, OLD.decision, OLD.session_connections);
END;

CREATE TRIGGER retain_network_session BEFORE DELETE ON network_sessions
WHEN OLD.store_epoch=(SELECT store_epoch FROM store_meta WHERE singleton=1)
BEGIN SELECT RAISE(ABORT,'live network history'); END;

CREATE TRIGGER reset_network_publication AFTER UPDATE OF store_epoch ON network_policy
WHEN NEW.store_epoch!=OLD.store_epoch
BEGIN
    UPDATE network_publication SET store_epoch=NEW.store_epoch,published=NULL;
END;

CREATE TRIGGER confirm_network_session AFTER UPDATE OF phase ON network_sessions
WHEN NEW.phase='confirmed'
BEGIN
    UPDATE network_publication SET published=(SELECT last_issued FROM network_frontier)
    WHERE (SELECT settled FROM network_frontier);
END;

-- A proven stop or handoff may retire the last unconfirmed participant.
-- Never allow a retired lifetime back into the published set.
CREATE TRIGGER retire_network_session AFTER UPDATE OF active ON bindings
WHEN OLD.active=1 AND NEW.active=0
BEGIN
    UPDATE network_publication SET published=(SELECT last_issued FROM network_frontier)
    WHERE (SELECT settled AND published IS NOT last_issued FROM network_frontier);
END;
CREATE TRIGGER retain_network_binding BEFORE UPDATE ON bindings
WHEN ((OLD.active=0 AND NEW.active=1)
      OR (NEW.binding_id,NEW.execution_id,NEW.attempt,NEW.instance_id,NEW.instance_epoch)
      IS NOT (OLD.binding_id,OLD.execution_id,OLD.attempt,OLD.instance_id,OLD.instance_epoch))
    AND EXISTS (SELECT 1 FROM network_sessions WHERE binding_id=OLD.binding_id)
BEGIN SELECT RAISE(ABORT,'invalid network lifetime'); END;
CREATE TRIGGER protect_network_binding BEFORE INSERT ON bindings
WHEN EXISTS (SELECT 1 FROM network_sessions WHERE binding_id=NEW.binding_id)
BEGIN SELECT RAISE(ABORT,'duplicate network lifetime'); END;

CREATE TRIGGER guard_network_publication BEFORE UPDATE ON network_publication
BEGIN
    SELECT RAISE(ABORT,'invalid network publication') WHERE
        NEW.store_epoch IS NOT (SELECT store_epoch FROM network_policy WHERE singleton=1)
        OR (NEW.store_epoch!=OLD.store_epoch AND NEW.published IS NOT NULL)
        OR (NEW.store_epoch=OLD.store_epoch AND
            (NEW.published IS NULL OR NEW.published<OLD.published OR
             NOT EXISTS (SELECT 1 FROM network_frontier WHERE settled AND last_issued=NEW.published)));
END;
CREATE TRIGGER retain_network_publication BEFORE DELETE ON network_publication
BEGIN SELECT RAISE(ABORT,'required publication barrier'); END;
CREATE TRIGGER protect_network_publication BEFORE INSERT ON network_publication
BEGIN SELECT RAISE(ABORT,'duplicate publication barrier'); END;

-- Reconstruct immutable execution identity without copying it into either slot.
-- Keep broken joins visible so damaged rows cannot disappear on startup.
CREATE VIEW network_history AS
SELECT n.*,b.attempt,b.active,x.task_id,x.execution_id,x.generation,x.instance_id,x.instance_epoch,
       t.revision AS current_revision,t.control_version AS current_control
FROM network_sessions n LEFT JOIN bindings b USING(binding_id)
LEFT JOIN executions x USING(execution_id) LEFT JOIN tasks t USING(task_id);
