-- Receipt sequences and task projections survive pruning. No replay cursor
-- can cross a missing sequence, even if the entire prefix was discarded.
ALTER TABLE event_cursor ADD COLUMN retained_after INTEGER NOT NULL DEFAULT 0
    CHECK (retained_after BETWEEN 0 AND high_water);
-- Older formats had no replay boundary. Preserve every old row, but only
-- advertise the suffix after the last gap as safe to replay.
UPDATE event_cursor SET retained_after=CASE
    WHEN EXISTS (SELECT 1 FROM events WHERE seq=high_water) THEN (
        SELECT e.seq-1 FROM events e
        WHERE NOT EXISTS (SELECT 1 FROM events previous WHERE previous.seq=e.seq-1)
        ORDER BY e.seq DESC LIMIT 1
    )
    ELSE high_water
END;

-- Existing events begin aging at activation. New events are stamped by the
-- writer before commit. Zero never qualifies for age-based removal.
ALTER TABLE events ADD COLUMN recorded_at INTEGER NOT NULL DEFAULT 0 CHECK (recorded_at>=0);
CREATE INDEX unstamped_events ON events(seq) WHERE recorded_at=0;
CREATE TRIGGER advance_retention AFTER DELETE ON events
BEGIN
    UPDATE event_cursor SET retained_after=max(retained_after,OLD.seq) WHERE singleton=1;
END;
