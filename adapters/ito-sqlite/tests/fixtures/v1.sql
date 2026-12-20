-- Data in the first format, before store_epochs and writer_build existed.
-- 0x49544f31 = ITO1. Apply after migrations 001, 002 and 003.
PRAGMA application_id = 1230262065;
PRAGMA user_version = 1;
INSERT INTO store_meta(singleton, profile_id, store_epoch) VALUES (1, 7, 11);
INSERT INTO request_windows(window_id, principal_id, store_epoch, issued_at, expires_at)
VALUES (19, 3, 11, 100, 200);
