-- Epoch 0 is reserved for legacy, unpartitioned identities. The host must
-- never issue the same epoch to another history of the same profile.
CREATE TABLE identity_sequence (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    store_epoch INTEGER NOT NULL CHECK (store_epoch BETWEEN 1 AND 2147483647),
    serial INTEGER NOT NULL CHECK (serial BETWEEN 0 AND 4294967295)
) STRICT;
INSERT INTO identity_sequence SELECT singleton, store_epoch, 0 FROM store_meta;

-- A reservation does not authorize creation. A successful acceptance consumes
-- it atomically. A rejected plan neither creates a task nor releases a number.
CREATE TABLE identity_reservations (
    principal_id INTEGER NOT NULL REFERENCES principals,
    request_id INTEGER NOT NULL CHECK (request_id > 0),
    window_id INTEGER NOT NULL REFERENCES request_windows,
    identity INTEGER NOT NULL UNIQUE CHECK (identity > 0),
    expires_at INTEGER NOT NULL CHECK (expires_at > 0),
    PRIMARY KEY (principal_id, request_id, window_id)
) STRICT;
CREATE INDEX reservation_expiry ON identity_reservations(expires_at);
