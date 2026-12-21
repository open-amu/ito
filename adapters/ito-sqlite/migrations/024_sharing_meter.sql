-- A binding-local counter is not the task's cross-execution total.
-- NULL is canonical zero and preserves every existing format-1 digest.
ALTER TABLE checkpoints ADD COLUMN active_counter BLOB
    CHECK(active_counter IS NULL OR (length(active_counter)=8 AND active_counter!=zeroblob(8)));

-- NULL means the transfer was open or predates this proof. Zero means
-- a drained writer with no possibly applied resume. Unanswered actions
-- count immediately. Only non-delivery or proven non-execution is safe.
ALTER TABLE checkpoints ADD COLUMN drained_after_resume INTEGER
    CHECK(drained_after_resume IS NULL OR drained_after_resume>=0);
CREATE INDEX resume_history ON control_actions(execution_id,binding_id,control_id)
    WHERE kind='resume' AND state NOT IN ('unpublished','not_applied');
CREATE VIEW possible_resumes AS
    SELECT execution_id,binding_id,control_id FROM control_actions
    WHERE kind='resume' AND state NOT IN ('unpublished','not_applied');
CREATE TRIGGER check_meter_fence BEFORE INSERT ON checkpoints
WHEN NEW.drained_after_resume IS NOT NULL
BEGIN
    SELECT RAISE(ABORT,'invalid resume watermark')
    WHERE NEW.drained_after_resume!=coalesce((
        SELECT max(control_id) FROM possible_resumes
         WHERE execution_id=NEW.execution_id AND binding_id=NEW.binding_id
    ),0) OR EXISTS (
        SELECT 1 FROM control_actions
         WHERE binding_id=NEW.binding_id AND state IN ('dispatching','uncertain','stopping')
           AND superseded_epoch IS NULL
    );
END;
