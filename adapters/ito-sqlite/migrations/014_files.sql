-- Immutable manifests survive removal for receipt replay and identification.
-- The container owns the entire subtree, including intermediate directories.
-- Physical identities use unsigned big-endian bytes, independent of SQLite INTEGER.
CREATE TABLE file_manifests (
    execution_id INTEGER PRIMARY KEY REFERENCES executions,
    root_device BLOB NOT NULL CHECK(length(root_device)=8),
    root_inode BLOB NOT NULL CHECK(length(root_inode)=8),
    container_inode BLOB NOT NULL CHECK(length(container_inode)=8),
    token TEXT NOT NULL CHECK(length(token)=32 AND token NOT GLOB '*[^a-f0-9]*'),
    file_count INTEGER NOT NULL CHECK(file_count BETWEEN 1 AND 256),
    UNIQUE(root_device,root_inode,token),
    UNIQUE(root_device,container_inode)
) STRICT;

CREATE TABLE artifacts (
    execution_id INTEGER NOT NULL REFERENCES file_manifests,
    ordinal INTEGER NOT NULL CHECK(ordinal BETWEEN 0 AND 255),
    path TEXT NOT NULL CHECK(length(CAST(path AS BLOB)) BETWEEN 1 AND 1024),
    comparison_key TEXT NOT NULL CHECK(length(CAST(comparison_key AS BLOB)) BETWEEN 1 AND 1024),
    kind TEXT NOT NULL CHECK(kind IN ('payload','boundary','temporary','control','hidden')),
    device BLOB NOT NULL CHECK(length(device)=8),
    inode BLOB NOT NULL CHECK(length(inode)=8),
    PRIMARY KEY(execution_id,ordinal),
    UNIQUE(execution_id,path),
    UNIQUE(execution_id,comparison_key),
    UNIQUE(execution_id,ordinal,device,inode)
) STRICT;

-- Every artifact is held for exactly as long as its logical output claim.
CREATE TABLE file_claims (
    execution_id INTEGER NOT NULL REFERENCES claims(execution_id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    device BLOB NOT NULL,
    inode BLOB NOT NULL,
    PRIMARY KEY(device,inode),
    FOREIGN KEY(execution_id,ordinal,device,inode)
        REFERENCES artifacts(execution_id,ordinal,device,inode)
) STRICT;
CREATE INDEX held_files ON file_claims(execution_id);

-- The physical names are permanent, even once the logical output is reusable.
CREATE TRIGGER protect_manifest_update BEFORE UPDATE ON file_manifests
BEGIN SELECT RAISE(ABORT,'immutable manifest'); END;
CREATE TRIGGER protect_manifest_delete BEFORE DELETE ON file_manifests
BEGIN SELECT RAISE(ABORT,'immutable manifest'); END;
CREATE TRIGGER protect_artifact_update BEFORE UPDATE ON artifacts
BEGIN SELECT RAISE(ABORT,'immutable artifact'); END;
CREATE TRIGGER protect_artifact_delete BEFORE DELETE ON artifacts
BEGIN SELECT RAISE(ABORT,'immutable artifact'); END;
CREATE TRIGGER check_artifact BEFORE INSERT ON artifacts
BEGIN
    SELECT RAISE(ABORT,'invalid artifact') WHERE NOT EXISTS (
        SELECT 1 FROM file_manifests WHERE execution_id=NEW.execution_id
        AND root_device=NEW.device AND NEW.ordinal<file_count
        AND NEW.inode NOT IN (root_inode,container_inode));
    SELECT RAISE(ABORT,'overlapping artifacts') WHERE EXISTS (
        SELECT 1 FROM artifacts a WHERE a.execution_id=NEW.execution_id AND (
            instr(a.path, NEW.path || '/')=1 OR instr(NEW.path, a.path || '/')=1
            OR instr(a.comparison_key, NEW.comparison_key || '/')=1
            OR instr(NEW.comparison_key, a.comparison_key || '/')=1));
END;
