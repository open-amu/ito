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
    -- Recomputed with the denials on every rebuild. A closed preparation
    -- can still be reserving a future opening, including explicit peers.
    target_mask INTEGER NOT NULL CHECK (target_mask>=0 AND (target_mask & capabilities)=target_mask),
    explicit_peers INTEGER NOT NULL CHECK (explicit_peers IN (0,1) AND (target_mask!=0 OR explicit_peers=0)),
    -- Preserve the actual instruction independently of the mutable overlap.
    -- Only activation can use the wider target selected by the policy.
    stage TEXT NOT NULL CHECK (stage IN ('prepare','activate')),
    prepared_sequence INTEGER CHECK (prepared_sequence>0 AND prepared_sequence<sequence),
    session_mask INTEGER NOT NULL CHECK (session_mask>=0 AND (session_mask & target_mask)=session_mask),
    session_connections INTEGER CHECK (session_connections BETWEEN 1 AND connection_limit),
    session_download INTEGER CHECK (session_download BETWEEN 1 AND download_limit),
    session_upload INTEGER CHECK (session_upload BETWEEN 1 AND upload_limit),
    overlap_mask INTEGER NOT NULL CHECK (overlap_mask>=0 AND (overlap_mask & session_mask)=overlap_mask),
    overlap_connections INTEGER CHECK (overlap_connections BETWEEN 1 AND session_connections),
    overlap_download INTEGER CHECK (overlap_download BETWEEN 1 AND session_download),
    overlap_upload INTEGER CHECK (overlap_upload BETWEEN 1 AND session_upload),

    PRIMARY KEY (binding_id,slot),
    CHECK ((capabilities=0) = (connection_limit IS NULL)),
    CHECK ((capabilities=0) = (download_limit IS NULL)),
    CHECK ((capabilities=0) = (upload_limit IS NULL)),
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

-- Keep the latest issuance across retired writers so serials cannot be reused.
CREATE UNIQUE INDEX network_order ON network_sessions(store_epoch,slot,sequence);
CREATE UNIQUE INDEX network_preparation ON network_sessions(store_epoch,prepared_sequence)
WHERE prepared_sequence IS NOT NULL;
CREATE INDEX network_live ON bindings(binding_id) WHERE active=1;
CREATE TABLE network_publication (
    singleton INTEGER PRIMARY KEY CHECK (singleton=1),
    store_epoch INTEGER NOT NULL REFERENCES store_epochs,
    published INTEGER CHECK (published>0)
) STRICT;
INSERT INTO network_publication(singleton,store_epoch) SELECT singleton,store_epoch FROM store_meta;

-- A participant is outstanding without a current physical confirmation.
-- Mirror NetworkAction::can_open for the target, even when its preparation
-- is closed. A confirmed withdrawal needs no permission to open.
CREATE VIEW network_waiting AS
SELECT p.store_epoch, b.binding_id
FROM network_policy p JOIN bindings b INDEXED BY network_live ON b.active=1
LEFT JOIN executions x ON x.execution_id=b.execution_id
LEFT JOIN tasks t ON t.task_id=x.task_id
LEFT JOIN claims c ON c.output_id=t.output_id AND c.task_id=t.task_id
LEFT JOIN network_sessions n ON n.binding_id=b.binding_id AND n.slot='latest'
    AND n.store_epoch=p.store_epoch
WHERE x.active IS NOT 1 OR t.released IS NOT 0 OR c.execution_id IS NOT b.execution_id
    OR n.phase IS NOT 'confirmed' OR n.control_version IS NOT t.control_version
    OR n.network_version!=p.network_version
    OR (n.target_mask!=0 AND (
        t.desired!='run' OR t.frozen_after_restore!=0 OR b.paused!=0
        OR NOT EXISTS (SELECT 1 FROM recovery_barrier r
                       WHERE r.store_epoch=p.store_epoch AND r.verified=1)
        OR EXISTS (SELECT 1 FROM quarantines q WHERE q.execution_id=b.execution_id)
        OR NOT EXISTS (SELECT 1 FROM outbox o WHERE o.kind='create'
                       AND o.execution_id=b.execution_id AND o.last_attempt=b.attempt
                       AND o.state='confirmed' AND o.result='applied' AND o.binding_id=b.binding_id)));

CREATE VIEW network_frontier AS
SELECT p.store_epoch, p.network_version, g.published,
       (SELECT MAX(sequence) FROM network_sessions WHERE slot='latest'
        AND store_epoch=p.store_epoch) AS last_issued,
       NOT EXISTS (SELECT 1 FROM network_waiting) AS settled
FROM network_policy p JOIN network_publication g USING(singleton,store_epoch);

-- A restart must drop even older grants, preserving their send identity.
CREATE VIEW network_proofs AS
SELECT n.binding_id, n.target_mask
FROM network_sessions n JOIN store_meta m USING(store_epoch)
JOIN bindings b USING(binding_id)
WHERE b.active=1 AND n.slot='latest' AND (n.phase='confirmed' OR n.overlap_mask!=0);

-- Revoking recovery proof in the current history invalidates all openings.
-- A later survey alone cannot reconfirm an issued network permission.
CREATE TRIGGER withdraw_network_proofs AFTER UPDATE OF verified ON recovery_barrier
WHEN NEW.store_epoch=OLD.store_epoch AND OLD.verified=1 AND NEW.verified=0
BEGIN
    UPDATE network_sessions
    SET phase='unverified',overlap_mask=0,overlap_connections=NULL,overlap_download=NULL,overlap_upload=NULL
    WHERE slot='latest' AND binding_id IN (SELECT binding_id FROM network_proofs WHERE target_mask!=0);
END;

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
