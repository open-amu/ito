-- The v9 picker is sealed, the preceding execution has retired and
-- the watch reader has already consumed all but the last checkpoint.
DELETE FROM events WHERE seq < (SELECT max(seq) FROM events);
PRAGMA user_version=9;
