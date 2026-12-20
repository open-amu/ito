-- This v3 store has an outstanding request in the original v1 window.
-- Its sequence has advanced beyond the ID of the pending request.
INSERT INTO store_epochs VALUES (11, NULL, 'upgraded');
INSERT INTO principals VALUES (3, 1, 1);
UPDATE identity_sequence SET serial=42;
INSERT INTO identity_reservations(principal_id,request_id,window_id,identity,expires_at)
VALUES (3, 4, 19, (11 << 32) | 23, 200);
PRAGMA user_version=3;
