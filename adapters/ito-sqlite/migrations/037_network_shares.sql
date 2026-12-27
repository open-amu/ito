-- Version 13 and earlier assigned the entire policy to each eligible
-- session, bounded by the driver ceiling and the aggregate reservation.
ALTER TABLE network_policy ADD COLUMN budget_shares INTEGER NOT NULL DEFAULT 1
    CHECK (budget_shares BETWEEN 1 AND 255 AND (capabilities!=0 OR budget_shares=1));
ALTER TABLE network_sessions ADD COLUMN budget_shares INTEGER NOT NULL DEFAULT 1
    CHECK (budget_shares BETWEEN 1 AND 255 AND (capabilities!=0 OR budget_shares=1))
    CHECK (session_mask=0 OR (
        session_connections<=max(1,connection_limit/budget_shares) AND
        session_download<=max(1,download_limit/budget_shares) AND
        session_upload<=max(1,upload_limit/budget_shares)));

-- Changing only the divisor is a real edit. The predecessor and restore
-- constraints remain the same as for all other policy changes.
DROP TRIGGER guard_network_policy;
CREATE TRIGGER guard_network_policy BEFORE UPDATE ON network_policy
BEGIN
    SELECT RAISE(ABORT,'wrong policy history')
    WHERE NOT EXISTS (SELECT 1 FROM store_meta WHERE store_epoch=NEW.store_epoch);
    SELECT RAISE(ABORT,'invalid policy advance')
    WHERE NEW.store_epoch=OLD.store_epoch AND (
        OLD.network_version=9223372036854775807 OR NEW.network_version!=OLD.network_version+1 OR
        (NEW.capabilities,NEW.connection_limit,NEW.download_limit,NEW.upload_limit,
         NEW.metered,NEW.low_battery,NEW.paused,NEW.switching,NEW.budget_shares) IS
        (OLD.capabilities,OLD.connection_limit,OLD.download_limit,OLD.upload_limit,
         OLD.metered,OLD.low_battery,OLD.paused,OLD.switching,OLD.budget_shares));
    SELECT RAISE(ABORT,'invalid policy reset')
    WHERE NEW.store_epoch!=OLD.store_epoch AND (
        NEW.network_version!=1 OR NOT EXISTS (
            SELECT 1 FROM store_epochs WHERE store_epoch=NEW.store_epoch
                AND previous_epoch=OLD.store_epoch AND reason='restored'));
END;

CREATE TRIGGER issue_session_shares BEFORE INSERT ON network_sessions
WHEN NEW.budget_shares IS NOT (SELECT budget_shares FROM network_policy WHERE singleton=1)
BEGIN SELECT RAISE(ABORT,'wrong initial budget shares'); END;

-- A confirmation only observes the previous grant. A new divisor needs
-- a new preparation, even when the requested capabilities are unchanged.
CREATE TRIGGER guard_session_shares BEFORE UPDATE ON network_sessions
BEGIN
    SELECT RAISE(ABORT,'changed budget shares outside preparation')
    WHERE NEW.budget_shares!=OLD.budget_shares AND (
        NEW.phase!='pending' OR NEW.stage!='prepare' OR NEW.network_version<=OLD.network_version);
    SELECT RAISE(ABORT,'wrong session budget shares')
    WHERE NEW.phase='pending' AND NEW.budget_shares IS NOT (
        SELECT budget_shares FROM network_policy WHERE singleton=1);
END;
