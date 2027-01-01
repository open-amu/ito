-- One immutable cut separates orders issued under the previous rules
-- from new grants. Initialize with the real frontier and domain bounds.
CREATE TABLE network_cutover (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    store_epoch INTEGER NOT NULL REFERENCES store_epochs,
    last_sequence INTEGER NOT NULL CHECK(last_sequence>=0),
    default_connections INTEGER NOT NULL CHECK(default_connections>0),
    max_connections INTEGER NOT NULL CHECK(max_connections>=default_connections),
    max_rate INTEGER NOT NULL CHECK(max_rate>0),
    digest BLOB NOT NULL CHECK(length(digest)=32)
) STRICT;
CREATE TRIGGER guard_network_cutover BEFORE INSERT ON network_cutover
WHEN EXISTS (SELECT 1 FROM network_cutover)
 OR NOT EXISTS (SELECT 1 FROM network_frontier WHERE store_epoch=NEW.store_epoch
                AND coalesce(last_issued,0)=NEW.last_sequence)
BEGIN SELECT RAISE(ABORT,'invalid network cutover'); END;
CREATE TRIGGER protect_network_cutover BEFORE UPDATE ON network_cutover
BEGIN SELECT RAISE(ABORT,'immutable network cutover'); END;
CREATE TRIGGER retain_network_cutover BEFORE DELETE ON network_cutover
BEGIN SELECT RAISE(ABORT,'required network cutover'); END;

CREATE TRIGGER guard_task_connections BEFORE INSERT ON task_edits
WHEN NEW.kind='limits' AND NOT EXISTS (
    SELECT 1 FROM network_cutover WHERE hex(substr(NEW.operand,1,4))<=printf('%08X',max_connections))
BEGIN SELECT RAISE(ABORT,'too many task connections'); END;

CREATE TRIGGER issue_network_session BEFORE INSERT ON network_sessions
BEGIN
    SELECT RAISE(ABORT,'invalid initial network setting') WHERE NEW.phase!='pending'
        OR NEW.stage!='prepare' OR NEW.session_mask!=0 OR NEW.overlap_mask!=0 OR NOT EXISTS (
            SELECT 1 FROM network_frontier WHERE store_epoch=NEW.store_epoch
            AND network_version=NEW.network_version AND NEW.sequence=coalesce(last_issued,0)+1)
        OR EXISTS (SELECT 1 FROM network_sessions WHERE binding_id=NEW.binding_id AND slot=NEW.slot)
        OR NOT EXISTS (SELECT 1 FROM bindings WHERE binding_id=NEW.binding_id AND active=1);
END;
CREATE TRIGGER retain_network_session BEFORE DELETE ON network_sessions
WHEN OLD.store_epoch=(SELECT store_epoch FROM store_meta WHERE singleton=1)
BEGIN SELECT RAISE(ABORT,'live network history'); END;

-- Fresh sends use the exact policy budget. An older pending command
-- may still lose its proof after that policy has been replaced.
CREATE TRIGGER issue_session_budget BEFORE INSERT ON network_sessions
WHEN NOT EXISTS (
    SELECT 1 FROM network_policy p WHERE p.singleton=1 AND
        (p.connection_limit,p.requested_connections,p.download_limit,p.upload_limit,p.budget_shares)
        IS (NEW.connection_limit,NEW.requested_connections,NEW.download_limit,NEW.upload_limit,NEW.budget_shares))
BEGIN SELECT RAISE(ABORT,'wrong initial budget'); END;

CREATE TRIGGER guard_session_shares BEFORE UPDATE ON network_sessions
BEGIN
    SELECT RAISE(ABORT,'changed budget shares outside preparation')
    WHERE NEW.budget_shares!=OLD.budget_shares AND (
        NEW.phase!='pending' OR NEW.stage!='prepare' OR NEW.network_version<=OLD.network_version);
END;

CREATE TRIGGER advance_session_grant BEFORE UPDATE ON network_sessions
BEGIN
    SELECT RAISE(ABORT,'wrong pending budget') WHERE NEW.phase='pending' AND NOT EXISTS (
        SELECT 1 FROM network_policy p WHERE p.singleton=1 AND
            (p.connection_limit,p.requested_connections,p.download_limit,p.upload_limit,p.budget_shares)
            IS (NEW.connection_limit,NEW.requested_connections,NEW.download_limit,NEW.upload_limit,NEW.budget_shares));
    SELECT RAISE(ABORT,'invalid network identity') WHERE
        OLD.slot!='latest' OR NEW.slot!=OLD.slot OR NEW.binding_id!=OLD.binding_id
        OR NEW.store_epoch!=OLD.store_epoch OR NEW.network_version<OLD.network_version
        OR NEW.task_revision<OLD.task_revision OR NEW.control_version<OLD.control_version
        OR (OLD.privacy='private' AND NEW.privacy!='private')
        OR NOT EXISTS (SELECT 1 FROM network_policy WHERE store_epoch=NEW.store_epoch
                       AND (NEW.phase='unverified' OR network_version=NEW.network_version))
        OR NOT EXISTS (SELECT 1 FROM bindings WHERE binding_id=NEW.binding_id AND active=1);
    SELECT RAISE(ABORT,'invalid network sequence') WHERE NEW.phase='pending'
        AND NEW.sequence IS NOT (SELECT last_issued+1 FROM network_frontier);
    -- Only revocation and a fresh closed preparation may replace an
    -- old send. Its reply can never acquire a larger physical range.
    SELECT RAISE(ABORT,'historical network grant') WHERE NEW.phase!='unverified'
       AND (NEW.phase!='pending' OR NEW.session_mask!=0)
       AND EXISTS (SELECT 1 FROM network_cutover
                    WHERE (OLD.store_epoch,OLD.sequence)<=(store_epoch,last_sequence));
    SELECT RAISE(ABORT,'unsafe finite rate') WHERE NEW.phase!='unverified' AND NEW.session_mask!=0
        AND NOT EXISTS (SELECT 1 FROM network_cutover
          WHERE (NEW.session_download=4294967295 OR NEW.session_download<=max_rate)
            AND (NEW.session_upload=4294967295 OR NEW.session_upload<=max_rate));
    -- A reply can survive a progress revision, never a new control.
    -- Invalidation and a closed preparation need no earlier grant.
    SELECT RAISE(ABORT,'stale network setting or excess task allocation')
    WHERE (NEW.phase='confirmed' OR (NEW.phase='pending' AND NEW.session_mask!=0))
      AND NOT EXISTS (
        SELECT 1 FROM bindings b JOIN executions x USING(execution_id) JOIN tasks t USING(task_id)
        JOIN network_cutover k ON k.singleton=1
        LEFT JOIN task_edits l ON l.task_id=t.task_id AND l.control_version=(
            SELECT max(control_version) FROM task_edits
             WHERE task_id=t.task_id AND kind='limits' AND control_version<=NEW.control_version)
         WHERE b.binding_id=NEW.binding_id AND t.control_version=NEW.control_version
           AND t.revision>=NEW.task_revision AND (NEW.phase='confirmed' OR t.revision=NEW.task_revision)
           AND (NEW.session_mask=0 OR (NEW.session_connections<=k.max_connections
           AND CASE WHEN l.operand IS NULL OR substr(l.operand,1,4)=zeroblob(4)
                    THEN NEW.session_connections<=k.default_connections
                    ELSE hex(substr(l.operand,1,4))>=printf('%08X',NEW.session_connections) END
           AND (l.operand IS NULL OR substr(l.operand,5,4)=zeroblob(4)
                OR hex(substr(l.operand,5,4))>=printf('%08X',NEW.session_download))
           AND (l.operand IS NULL OR substr(l.operand,9,4)=zeroblob(4)
                OR hex(substr(l.operand,9,4))>=printf('%08X',NEW.session_upload)))));
    SELECT RAISE(ABORT,'network preparation crossed a withdrawal')
    WHERE NEW.phase='pending' AND NEW.stage='prepare' AND NEW.session_mask!=0
      AND OLD.control_version!=NEW.control_version AND (
        OLD.phase!='confirmed' OR OLD.task_revision>=NEW.task_revision
        OR OLD.session_mask!=OLD.target_mask OR
        (NEW.network_version,NEW.capabilities,NEW.connection_limit,NEW.requested_connections,NEW.download_limit,NEW.upload_limit,
         NEW.metered,NEW.low_battery,NEW.paused,NEW.switching,NEW.budget_shares,
         NEW.build_mask,NEW.driver_mask,NEW.probe_mask,NEW.source_mask,NEW.user_mask,
         NEW.privacy,NEW.output_authorized,NEW.decision,NEW.target_mask,NEW.explicit_peers,
         NEW.session_mask,NEW.session_connections,NEW.session_download,NEW.session_upload)
        IS NOT
        (OLD.network_version,OLD.capabilities,OLD.connection_limit,OLD.requested_connections,OLD.download_limit,OLD.upload_limit,
         OLD.metered,OLD.low_battery,OLD.paused,OLD.switching,OLD.budget_shares,
         OLD.build_mask,OLD.driver_mask,OLD.probe_mask,OLD.source_mask,OLD.user_mask,
         OLD.privacy,OLD.output_authorized,OLD.decision,OLD.target_mask,OLD.explicit_peers,
         OLD.session_mask,OLD.session_connections,OLD.session_download,OLD.session_upload)
        OR NOT EXISTS (
          SELECT 1 FROM bindings b JOIN executions x USING(execution_id)
          JOIN tasks t USING(task_id) JOIN claims c USING(execution_id,task_id,output_id)
          JOIN task_continuity i USING(task_id,control_version)
          JOIN network_frontier f ON f.store_epoch=NEW.store_epoch
         WHERE b.binding_id=NEW.binding_id AND b.paused=0 AND x.active=1
           AND t.desired='run' AND t.frozen_after_restore=0 AND t.released=0
           AND t.control_version=NEW.control_version AND t.revision=NEW.task_revision
           AND f.published>=OLD.sequence AND OLD.control_version>=i.continuous_from
           AND i.continuous_from=coalesce((
               SELECT continuous_from FROM task_continuity
                WHERE task_id=t.task_id AND control_version=OLD.control_version),OLD.control_version)));
    -- A fresh preparation cannot bypass an earlier restriction even if
    -- the last requested widening still lacks its physical observation.
    SELECT RAISE(ABORT,'preparation widened the network')
    WHERE NEW.phase='pending' AND NEW.stage='prepare' AND NEW.session_mask!=0 AND (
        NEW.network_version-OLD.network_version>1
        OR NEW.explicit_peers>OLD.explicit_peers
        OR (NEW.session_mask & OLD.session_mask)!=NEW.session_mask
        OR NEW.session_connections>OLD.session_connections
        OR NEW.session_download>OLD.session_download OR NEW.session_upload>OLD.session_upload
        OR (NOT (OLD.phase='confirmed' AND EXISTS (
                SELECT 1 FROM network_frontier WHERE published>=OLD.sequence))
            AND ((NEW.session_mask & OLD.overlap_mask)!=NEW.session_mask
                OR NEW.session_connections>OLD.overlap_connections
                OR NEW.session_download>OLD.overlap_download OR NEW.session_upload>OLD.overlap_upload)));

    -- The exact preparation must have crossed the profile barrier. Any
    -- change in policy, evidence or user authority starts over at preparation.
    SELECT RAISE(ABORT,'activation lacks a published preparation')
    WHERE NEW.phase='pending' AND NEW.stage='activate' AND (
        OLD.stage!='prepare' OR OLD.phase!='confirmed' OR OLD.sequence IS NOT NEW.prepared_sequence
        OR NOT EXISTS (SELECT 1 FROM network_frontier WHERE settled AND published=last_issued
                       AND published>=OLD.sequence)
        OR (NEW.overlap_mask,NEW.overlap_connections,NEW.overlap_download,NEW.overlap_upload)
        IS NOT (OLD.session_mask,OLD.session_connections,OLD.session_download,OLD.session_upload));

    -- A readback keeps the issued action. Lost physical proof withdraws
    -- even a previously verified overlap until an exact reply arrives.
    SELECT RAISE(ABORT,'invalid network confirmation') WHERE NEW.phase='confirmed' AND (
        OLD.phase NOT IN ('pending','unverified') OR
        (NEW.overlap_mask,NEW.overlap_connections,NEW.overlap_download,NEW.overlap_upload)
        IS NOT (OLD.overlap_mask,OLD.overlap_connections,OLD.overlap_download,OLD.overlap_upload));
    SELECT RAISE(ABORT,'no prior network grant') WHERE NEW.phase='unverified'
        AND OLD.phase!='confirmed' AND (OLD.phase!='pending' OR OLD.overlap_mask=0);
    SELECT RAISE(ABORT,'readback changed physical settings') WHERE NEW.phase!='pending' AND
        (NEW.sequence,NEW.task_revision,NEW.stage,NEW.prepared_sequence,
         NEW.session_mask,NEW.session_connections,NEW.session_download,NEW.session_upload)
        IS NOT
        (OLD.sequence,OLD.task_revision,OLD.stage,OLD.prepared_sequence,
         OLD.session_mask,OLD.session_connections,OLD.session_download,OLD.session_upload);
    SELECT RAISE(ABORT,'network target changed outside preparation')
    WHERE (NEW.phase!='pending' OR NEW.stage='activate') AND
        (NEW.control_version, NEW.network_version,
         NEW.capabilities, NEW.connection_limit, NEW.requested_connections, NEW.download_limit, NEW.upload_limit,
         NEW.metered, NEW.low_battery, NEW.paused, NEW.switching, NEW.build_mask,
         NEW.driver_mask, NEW.probe_mask, NEW.source_mask, NEW.user_mask, NEW.privacy,
         NEW.output_authorized, NEW.decision, NEW.target_mask, NEW.explicit_peers)
        IS NOT
        (OLD.control_version, OLD.network_version,
         OLD.capabilities, OLD.connection_limit, OLD.requested_connections, OLD.download_limit, OLD.upload_limit,
         OLD.metered, OLD.low_battery, OLD.paused, OLD.switching, OLD.build_mask,
         OLD.driver_mask, OLD.probe_mask, OLD.source_mask, OLD.user_mask, OLD.privacy,
         OLD.output_authorized, OLD.decision, OLD.target_mask, OLD.explicit_peers);
END;
