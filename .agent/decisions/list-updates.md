# Managed list delivery

**Decision.** Give a managed subscriber a complete list on first pull and on
expiration. The next pull confirms the previous update. Deliver each changed
row in order, including tombstones. Keep the cursor, grant, filter and queue
inside the subscription. Keep borrowed replay for hosts saving their own views.

Build the result once in the caller's row format. Charge its inline capacity to
one to four existing snapshot credits. Spend the stream reservation on a page
or a scan. Stop with `QuotaExceeded` if the whole result cannot fit. A narrower
range can then be subscribed to independently. Keep the stream credit through
expiration and release every temporary credit before retrying a refusal.

**Why.** Opening a managed client replaces the previous authorization. A saved
cursor cannot survive it. Even within one grant, later pages can include newer
changes, and a previously reserved smaller task ID can appear after the split.
Replay from the first page through the last one's position. Apply only newer
revisions to rows already present. The final grant and age check covers the join
with the latest observations. Only deliver a sample at or behind that position.

**Rejected.** A separate application cache would need the same reconciliation.
Holding an open database read across pulls ties a slow application to storage.
One cursor per page would move the consistency problem to every application.
Sending a newer status first could undo a pause or show progress before its seal.
Retaining a second permanent full list would multiply memory by the subscriber count.

**Open again when** a row gains variable data or a managed grant can outlive a
restart. Recalculate all three [memory bounds](../map/watch.md) and repeat the
[delivery and pruning checks](../evidence/list-updates.md).
