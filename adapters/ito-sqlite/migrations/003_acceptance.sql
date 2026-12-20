-- The database is profile-local. An authorization version changes on every
-- grant or revocation. Grant history is independent of receipt ownership.
CREATE TABLE principals (
    principal_id INTEGER PRIMARY KEY CHECK (principal_id > 0),
    authorization INTEGER NOT NULL CHECK (authorization > 0),
    active INTEGER NOT NULL CHECK (active IN (0,1))
) STRICT;

CREATE TABLE request_windows (
    window_id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (window_id > 0),
    principal_id INTEGER NOT NULL CHECK (principal_id > 0),
    store_epoch INTEGER NOT NULL CHECK (store_epoch > 0),
    issued_at INTEGER NOT NULL CHECK (issued_at > 0),
    expires_at INTEGER NOT NULL CHECK (expires_at > issued_at),
    UNIQUE (window_id, principal_id, store_epoch)
) STRICT;

-- Reserve this number inside the same transaction as the event. Retention
-- can remove every event without allowing an old sequence to be reused.
CREATE TABLE event_cursor (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    high_water INTEGER NOT NULL CHECK (high_water >= 0)
) STRICT;
INSERT INTO event_cursor VALUES (1, 0);

CREATE TABLE events (
    seq INTEGER PRIMARY KEY CHECK (seq > 0),
    task_id INTEGER NOT NULL REFERENCES tasks,
    revision INTEGER NOT NULL CHECK (revision > 0),
    control_version INTEGER NOT NULL CHECK (control_version BETWEEN 1 AND revision),
    kind TEXT NOT NULL CHECK (kind IN ('create','remove','dispatch','uncertain',
                                        'bound','rejected','not_applied','quarantine')),
    desired TEXT NOT NULL CHECK (desired IN ('run','removed')),
    creation TEXT NOT NULL CHECK (creation IN ('ready','dispatching','uncertain','bound',
                                                'rejected','superseded','quarantined')),
    UNIQUE (task_id, revision)
) STRICT;

CREATE TABLE operations (
    operation_id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (operation_id > 0),
    task_id INTEGER NOT NULL REFERENCES tasks,
    principal_id INTEGER NOT NULL REFERENCES principals,
    kind TEXT NOT NULL CHECK (kind IN ('create', 'remove')),
    UNIQUE (task_id, kind),
    UNIQUE (operation_id, task_id, principal_id)
) STRICT;
CREATE INDEX created_by_principal ON operations(principal_id,task_id) WHERE kind='create';

-- Optional host policy. A removed task can still own an output.
CREATE TABLE claim_limits (
    principal_id INTEGER PRIMARY KEY REFERENCES principals,
    maximum INTEGER NOT NULL CHECK (maximum BETWEEN 0 AND 4294967295)
) STRICT;

-- E1 commands have two nonzero numeric arguments. Retain the complete
-- versioned canonical bytes, avoiding collisions and native-width encoding.
CREATE TABLE receipts (
    profile_id INTEGER NOT NULL CHECK (profile_id > 0),
    principal_id INTEGER NOT NULL,
    request_id INTEGER NOT NULL CHECK (request_id > 0),
    window_id INTEGER NOT NULL,
    store_epoch INTEGER NOT NULL,
    expires_at INTEGER NOT NULL CHECK (expires_at > 0),
    canonical_version INTEGER NOT NULL CHECK (canonical_version = 1),
    fingerprint BLOB NOT NULL CHECK (length(fingerprint) = 17),
    operation_id INTEGER NOT NULL UNIQUE,
    task_id INTEGER NOT NULL,
    control_version INTEGER NOT NULL CHECK (control_version > 0),
    revision INTEGER NOT NULL CHECK (revision >= control_version),
    seq INTEGER NOT NULL UNIQUE CHECK (seq > 0),
    PRIMARY KEY (profile_id, principal_id, request_id),
    FOREIGN KEY (window_id, principal_id, store_epoch)
        REFERENCES request_windows(window_id, principal_id, store_epoch),
    FOREIGN KEY (operation_id, task_id, principal_id)
        REFERENCES operations(operation_id, task_id, principal_id)
) STRICT;
