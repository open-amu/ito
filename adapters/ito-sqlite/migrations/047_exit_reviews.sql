-- A diagnostic for one exact attempt. Neither a restart nor a restore
-- may obtain authority from this row.
CREATE TABLE exit_reviews (
    execution_id INTEGER PRIMARY KEY,
    attempt INTEGER NOT NULL,
    binding_id INTEGER,
    issued_epoch INTEGER NOT NULL REFERENCES store_epochs,
    principal_id INTEGER NOT NULL REFERENCES principals,
    authorization INTEGER NOT NULL CHECK(authorization>0),
    revision INTEGER NOT NULL CHECK(revision>0),
    holder_pid INTEGER NOT NULL CHECK(holder_pid BETWEEN 1 AND 4294967295),
    time_base TEXT NOT NULL CHECK(time_base IN ('linux','darwin','windows')),
    holder_start BLOB NOT NULL CHECK(length(holder_start)=8 AND holder_start!=zeroblob(8)),
    nonce BLOB NOT NULL CHECK(length(nonce)=16),
    verified_at INTEGER NOT NULL CHECK(verified_at>0),
    FOREIGN KEY(execution_id,attempt) REFERENCES attempts(execution_id,attempt),
    FOREIGN KEY(execution_id,attempt,binding_id) REFERENCES bindings(execution_id,attempt,binding_id),
    CHECK((execution_id >> 32)=issued_epoch)
) STRICT;

CREATE TRIGGER validate_exit_review BEFORE INSERT ON exit_reviews
BEGIN
    SELECT RAISE(ABORT,'stale exit review') WHERE NOT EXISTS(
        SELECT 1 FROM executions x JOIN claims c USING(execution_id,task_id)
        JOIN tasks t USING(task_id) JOIN operations o USING(task_id)
        JOIN principals p USING(principal_id) JOIN outbox a USING(execution_id)
        JOIN recovery_barrier r ON r.singleton=1
        WHERE x.execution_id=NEW.execution_id AND x.active=1 AND t.released=0
          AND t.frozen_after_restore=0 AND t.revision=NEW.revision
          AND o.kind='create' AND p.principal_id=NEW.principal_id
          AND p.active=1 AND p.authorization=NEW.authorization
          AND r.verified=1 AND r.store_epoch=NEW.issued_epoch
          AND a.kind='create' AND a.last_attempt=NEW.attempt
          AND ((a.state='uncertain' AND NEW.binding_id IS NULL)
            OR (a.result='applied' AND a.binding_id=NEW.binding_id AND EXISTS(
                SELECT 1 FROM bindings b WHERE b.binding_id=a.binding_id AND b.active=1))));
END;
CREATE TRIGGER retain_exit_review BEFORE DELETE ON exit_reviews
BEGIN
    SELECT RAISE(ABORT,'missing exit review');
END;
CREATE TRIGGER immutable_exit_review BEFORE UPDATE ON exit_reviews
BEGIN
    SELECT RAISE(ABORT,'changed exit review');
END;
