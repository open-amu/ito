-- Bit 2 is a listener. Otherwise require outgoing TCP (bit 0) and
-- a peer source (bits 4 through 9) to allocate the profile budget.
-- Count a binding once, even if it is authorized for several transports. Missing
-- or invalidated readbacks must never be mistaken for free capacity.
CREATE VIEW tracker_allocations AS
SELECT n.binding_id, n.network_version,
       n.session_connections, n.session_download, n.session_upload
FROM network_sessions n JOIN bindings b USING(binding_id)
JOIN network_policy p USING(store_epoch)
WHERE b.active=1 AND n.slot='latest'
  AND ((n.session_mask & 4)!=0 OR ((n.session_mask & 1)!=0 AND (n.session_mask & 1008)!=0));

-- A policy restriction may be awaiting withdrawal at startup. Its old
-- allocations remain fenced by the publication barrier until acknowledged.
CREATE VIEW tracker_budget_exceeded AS
SELECT p.singleton FROM tracker_allocations a JOIN network_policy p USING(network_version)
GROUP BY p.singleton
HAVING sum(a.session_connections)>p.connection_limit
    OR sum(a.session_download)>p.download_limit
    OR sum(a.session_upload)>p.upload_limit;

-- Only activation widens a grant. A restriction must still be issuable
-- while an older, larger policy is being withdrawn.
CREATE TRIGGER guard_tracker_budget AFTER UPDATE ON network_sessions
WHEN NEW.phase='pending' AND NEW.stage='activate'
 AND EXISTS (SELECT 1 FROM tracker_budget_exceeded)
BEGIN SELECT RAISE(ABORT,'profile transport budget exceeded'); END;
