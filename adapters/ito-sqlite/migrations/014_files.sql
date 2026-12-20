-- Immutable manifests survive removal for receipt replay and identification.
-- The container owns the entire subtree, including intermediate directories.
-- Persistent tokens follow their stamps across remounts. Only live claims
-- exclude other executions. Retained history never reserves an inode.
CREATE TABLE file_manifests (
    execution_id INTEGER PRIMARY KEY REFERENCES executions,
    root_token BLOB NOT NULL CHECK(length(root_token)=16 AND root_token!=zeroblob(16)),
    container_token BLOB NOT NULL CHECK(length(container_token)=16 AND container_token!=zeroblob(16)),
    file_count INTEGER NOT NULL CHECK(file_count BETWEEN 1 AND 256),
    CHECK(root_token!=container_token),
    UNIQUE(execution_id,container_token)
) STRICT;

CREATE TABLE artifacts (
    execution_id INTEGER NOT NULL REFERENCES file_manifests,
    ordinal INTEGER NOT NULL CHECK(ordinal BETWEEN 0 AND 255),
    path TEXT NOT NULL CHECK(length(CAST(path AS BLOB)) BETWEEN 1 AND 1024),
    comparison_key TEXT NOT NULL CHECK(length(CAST(comparison_key AS BLOB)) BETWEEN 1 AND 4096),
    kind TEXT NOT NULL CHECK(kind IN ('payload','boundary','temporary','control','hidden')),
    file_token BLOB NOT NULL CHECK(length(file_token)=16 AND file_token!=zeroblob(16)),
    PRIMARY KEY(execution_id,ordinal),
    UNIQUE(execution_id,path),
    UNIQUE(execution_id,comparison_key),
    UNIQUE(execution_id,ordinal,file_token)
) STRICT;

-- Every artifact is held for exactly as long as its logical output claim.
CREATE TABLE file_claims (
    execution_id INTEGER NOT NULL REFERENCES claims(execution_id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    file_token BLOB PRIMARY KEY,
    container_token BLOB NOT NULL,
    UNIQUE(container_token,ordinal),
    FOREIGN KEY(execution_id,container_token)
        REFERENCES file_manifests(execution_id,container_token),
    FOREIGN KEY(execution_id,ordinal,file_token)
        REFERENCES artifacts(execution_id,ordinal,file_token)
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
        AND NEW.ordinal<file_count
        AND NEW.file_token NOT IN (root_token,container_token));
    SELECT RAISE(ABORT,'overlapping artifacts') WHERE EXISTS (
        SELECT 1 FROM artifacts a WHERE a.execution_id=NEW.execution_id AND (
            instr(a.path, NEW.path || '/')=1 OR instr(NEW.path, a.path || '/')=1
            OR instr(a.comparison_key, NEW.comparison_key || '/')=1
            OR instr(NEW.comparison_key, a.comparison_key || '/')=1));
END;
