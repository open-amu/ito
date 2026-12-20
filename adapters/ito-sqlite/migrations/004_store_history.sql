-- v2 keeps the active epoch separate from the history of restored backups.
CREATE TABLE store_epochs (
    store_epoch    INTEGER PRIMARY KEY CHECK (store_epoch > 0),
    previous_epoch INTEGER REFERENCES store_epochs(store_epoch),
    reason         TEXT NOT NULL CHECK (reason IN ('created', 'upgraded', 'restored')),
    CHECK ((reason = 'restored') = (previous_epoch IS NOT NULL)),
    CHECK (previous_epoch IS NULL OR previous_epoch < store_epoch)
) STRICT;

CREATE TABLE writer_build (
    singleton       INTEGER PRIMARY KEY CHECK (singleton = 1),
    sqlite_version  TEXT NOT NULL CHECK (length(sqlite_version) > 0),
    source_id       TEXT NOT NULL CHECK (length(source_id) > 0),
    compile_options TEXT NOT NULL CHECK (length(compile_options) > 0)
) STRICT;
