-- Only an orderly host shutdown may acknowledge the final event watermark.
-- Older profiles and interrupted upgrades have no such proof.
CREATE TABLE shutdown_marker (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    clean INTEGER NOT NULL CHECK (clean IN (0, 1)),
    high_water INTEGER NOT NULL CHECK (high_water >= 0)
) STRICT;
INSERT INTO shutdown_marker VALUES (1, 0, 0);
