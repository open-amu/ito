-- One file belongs to a single profile. Only an isolated restore rotates its epoch.
CREATE TABLE store_meta (
    singleton   INTEGER PRIMARY KEY CHECK (singleton = 1),
    profile_id  INTEGER NOT NULL CHECK (profile_id > 0),
    store_epoch INTEGER NOT NULL CHECK (store_epoch > 0)
) STRICT;
