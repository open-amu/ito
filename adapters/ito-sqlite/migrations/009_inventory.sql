-- v2 allowed a lookup while the create was still in flight. Wake an older
-- suspension once, unless its snapshot already accounted for the timeout.
-- If that event was pruned, another read-only check is the safe fallback.
UPDATE inventories AS i SET status='pending', revision=t.revision, claimed=0
FROM outbox o JOIN executions x USING (execution_id) JOIN tasks t USING (task_id)
WHERE o.kind='create' AND o.state='uncertain' AND x.active=1
  AND i.execution_id=o.execution_id AND i.attempt=o.last_attempt
  AND i.status='suspended' AND i.revision<t.revision
  AND NOT EXISTS (
      SELECT 1 FROM events e WHERE e.task_id=t.task_id
        AND e.revision=i.revision AND e.creation='uncertain'
  );

-- An older writer also invalidates reliance on the latest absence proof.
-- Preserve the lease counter and any explicit suspension after discovery.
INSERT INTO inventories (execution_id, attempt, status, revision)
SELECT o.execution_id, o.last_attempt, 'pending', t.revision
FROM outbox o JOIN executions x USING (execution_id) JOIN tasks t USING (task_id)
WHERE o.kind='create' AND o.state IN ('ready','superseded') AND x.active=1
  AND EXISTS (SELECT 1 FROM quarantines q
              WHERE q.execution_id=o.execution_id AND q.attempt<o.last_attempt)
ON CONFLICT (execution_id, attempt) DO UPDATE SET
    status='pending', revision=excluded.revision, claimed=0
WHERE inventories.status='cancelled';
