-- A binding-local counter is not the task's cross-execution total.
-- NULL is canonical zero and preserves every existing format-1 digest.
ALTER TABLE checkpoints ADD COLUMN active_counter BLOB
    CHECK(active_counter IS NULL OR (length(active_counter)=8 AND active_counter!=zeroblob(8)));
