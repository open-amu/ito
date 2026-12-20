-- Only new allocations consume this budget. Existing reservations retain
-- their identities when a limit changes or the database is upgraded.
CREATE TABLE reservation_limits (
    principal_id INTEGER PRIMARY KEY REFERENCES principals,
    maximum INTEGER NOT NULL CHECK (maximum BETWEEN 0 AND 4294967295)
) STRICT;

-- Pending capacity spans all windows of a principal. Expired rows awaiting
-- bounded cleanup must not count against the limit.
CREATE INDEX reservation_principal_expiry ON identity_reservations(principal_id, expires_at);

-- The transaction claiming an output retires all competing preparations.
-- v3 did not retain the output. A retry can supply it for the first time.
ALTER TABLE identity_reservations ADD COLUMN output_id INTEGER CHECK (output_id > 0);
CREATE INDEX reservation_output ON identity_reservations(output_id);
