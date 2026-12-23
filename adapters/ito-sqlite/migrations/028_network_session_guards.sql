-- Only the latest slot may advance. A preparation attenuates the last
-- verified settings and a separate activation widens after publication.
CREATE TRIGGER issue_network_session BEFORE INSERT ON network_sessions
BEGIN
    SELECT RAISE(ABORT,'invalid initial network setting') WHERE NEW.phase!='pending'
        OR NEW.stage!='prepare' OR NEW.session_mask!=0 OR NEW.overlap_mask!=0 OR NOT EXISTS (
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
        OR NOT EXISTS (SELECT 1 FROM network_policy WHERE store_epoch=NEW.store_epoch
                       AND (NEW.phase='unverified' OR network_version=NEW.network_version))
        OR NOT EXISTS (SELECT 1 FROM bindings WHERE binding_id=NEW.binding_id AND active=1);
    SELECT RAISE(ABORT,'invalid network sequence') WHERE NEW.phase='pending'
        AND NEW.sequence IS NOT (SELECT last_issued+1 FROM network_frontier);
    -- A fresh preparation cannot bypass an earlier restriction even if
    -- the last requested widening still lacks its physical observation.
    SELECT RAISE(ABORT,'preparation widened the network')
    WHERE NEW.phase='pending' AND NEW.stage='prepare' AND NEW.session_mask!=0 AND (
        OLD.control_version!=NEW.control_version OR NEW.network_version-OLD.network_version>1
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

CREATE TRIGGER retain_network_session BEFORE DELETE ON network_sessions
WHEN OLD.store_epoch=(SELECT store_epoch FROM store_meta WHERE singleton=1)
BEGIN SELECT RAISE(ABORT,'live network history'); END;
