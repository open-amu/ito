-- Keep a published transport only across consecutive local settings.
-- Receipt history outlives event retention, a writer and a restore.
-- The predecessor probes seek backwards from the specific issued edit.
CREATE INDEX prior_network_command ON operations(task_id,operation_id)
    WHERE kind!='configure_task';
CREATE INDEX prior_tracker_command ON task_edits(task_id,operation_id)
    WHERE kind='trackers';
CREATE INDEX receipt_control ON receipts(task_id,control_version,operation_id);

-- Each local edit must continue a recorded command. Validate each link
-- when it is created so a read never walks an unbounded chain.
CREATE TRIGGER require_previous_control BEFORE INSERT ON task_edits
WHEN NEW.kind IN ('queue','limits','files') AND NOT EXISTS (
    SELECT 1 FROM receipts r JOIN operations o USING(operation_id,task_id,principal_id)
    LEFT JOIN task_edits e USING(operation_id,task_id,control_version)
    WHERE r.task_id=NEW.task_id AND r.control_version=NEW.control_version-1
      AND r.operation_id<NEW.operation_id AND (o.kind!='configure_task' OR e.operation_id IS NOT NULL))
BEGIN SELECT RAISE(ABORT,'missing previous control'); END;

-- The final ceiling is compared to the published range. An earlier
-- ceiling may have restricted that range even if the final one does
-- not. Seek just the two latest ceiling edits at the issued version.
CREATE VIEW task_continuity AS
SELECT e.task_id,e.control_version,
       max(p.control_version,coalesce((
           SELECT control_version FROM task_edits
            WHERE task_id=e.task_id AND kind='limits' AND control_version<=e.control_version
            ORDER BY control_version DESC LIMIT 1 OFFSET 1),0)) AS continuous_from
  FROM task_edits e JOIN receipts r USING(task_id,control_version,operation_id)
  JOIN operations o USING(task_id,operation_id,principal_id)
  JOIN receipts p ON p.task_id=e.task_id AND p.principal_id=r.principal_id
     AND p.control_version<e.control_version
     AND p.operation_id=max(
         coalesce((SELECT max(operation_id) FROM operations
                    WHERE task_id=e.task_id AND kind!='configure_task'
                      AND operation_id<e.operation_id),0),
         coalesce((SELECT max(operation_id) FROM task_edits
                    WHERE task_id=e.task_id AND kind='trackers'
                      AND operation_id<e.operation_id),0))
 WHERE o.kind='configure_task' AND e.kind IN ('queue','limits','files');

-- Only a new preparation may retain the exact previous physical range.
-- Activation and every readback still match the full control version.
DROP TRIGGER advance_network_session;
CREATE TRIGGER advance_network_session BEFORE UPDATE ON network_sessions
BEGIN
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
    -- A reply can survive a progress revision, never a new control.
    -- Invalidation and a closed preparation need no earlier grant.
    SELECT RAISE(ABORT,'stale network setting or excess task allocation')
    WHERE (NEW.phase='confirmed' OR (NEW.phase='pending' AND NEW.session_mask!=0))
      AND NOT EXISTS (
        SELECT 1 FROM bindings b JOIN executions x USING(execution_id) JOIN tasks t USING(task_id)
        LEFT JOIN task_edits l ON l.task_id=t.task_id AND l.control_version=(
            SELECT max(control_version) FROM task_edits
             WHERE task_id=t.task_id AND kind='limits' AND control_version<=NEW.control_version)
         WHERE b.binding_id=NEW.binding_id AND t.control_version=NEW.control_version
           AND t.revision>=NEW.task_revision AND (NEW.phase='confirmed' OR t.revision=NEW.task_revision)
           AND (NEW.session_mask=0 OR l.operand IS NULL OR (
               (substr(l.operand,1,4)=zeroblob(4) OR hex(substr(l.operand,1,4))>=printf('%08X',NEW.session_connections))
           AND (substr(l.operand,5,4)=zeroblob(4) OR hex(substr(l.operand,5,4))>=printf('%08X',NEW.session_download))
           AND (substr(l.operand,9,4)=zeroblob(4) OR hex(substr(l.operand,9,4))>=printf('%08X',NEW.session_upload)))));
    SELECT RAISE(ABORT,'network preparation crossed a withdrawal')
    WHERE NEW.phase='pending' AND NEW.stage='prepare' AND NEW.session_mask!=0
      AND OLD.control_version!=NEW.control_version AND (
        OLD.phase!='confirmed' OR OLD.task_revision>=NEW.task_revision
        OR OLD.session_mask!=OLD.target_mask OR
        (NEW.network_version,NEW.capabilities,NEW.connection_limit,NEW.download_limit,NEW.upload_limit,
         NEW.metered,NEW.low_battery,NEW.paused,NEW.switching,NEW.budget_shares,
         NEW.build_mask,NEW.driver_mask,NEW.probe_mask,NEW.source_mask,NEW.user_mask,
         NEW.privacy,NEW.output_authorized,NEW.decision,NEW.target_mask,NEW.explicit_peers,
         NEW.session_mask,NEW.session_connections,NEW.session_download,NEW.session_upload)
        IS NOT
        (OLD.network_version,OLD.capabilities,OLD.connection_limit,OLD.download_limit,OLD.upload_limit,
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
         NEW.capabilities, NEW.connection_limit, NEW.download_limit, NEW.upload_limit,
         NEW.metered, NEW.low_battery, NEW.paused, NEW.switching, NEW.build_mask,
         NEW.driver_mask, NEW.probe_mask, NEW.source_mask, NEW.user_mask, NEW.privacy,
         NEW.output_authorized, NEW.decision, NEW.target_mask, NEW.explicit_peers)
        IS NOT
        (OLD.control_version, OLD.network_version,
         OLD.capabilities, OLD.connection_limit, OLD.download_limit, OLD.upload_limit,
         OLD.metered, OLD.low_battery, OLD.paused, OLD.switching, OLD.build_mask,
         OLD.driver_mask, OLD.probe_mask, OLD.source_mask, OLD.user_mask, OLD.privacy,
         OLD.output_authorized, OLD.decision, OLD.target_mask, OLD.explicit_peers);
END;
