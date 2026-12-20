-- A live task with a replayable receipt and a prior operation ID watermark.
-- Keep the v3 request reservation distinct from this accepted creation.
INSERT INTO tasks VALUES ((11 << 32) | 42, 2, 3, 'run', 1, 1, 1, 0);
INSERT INTO executions VALUES ((11 << 32) | 42, (11 << 32) | 42, 1, 5, 6, 1);
INSERT INTO claims VALUES (3, (11 << 32) | 42, (11 << 32) | 42);
INSERT INTO outbox (execution_id,kind,state) VALUES ((11 << 32) | 42,'create','ready');
INSERT INTO operations VALUES (12, (11 << 32) | 42, 3, 'create');
UPDATE sqlite_sequence SET seq=64 WHERE name='operations';
INSERT INTO receipts VALUES (7,3,5,19,11,200,1,X'0100000000000000020000000000000003',12,(11 << 32) | 42,1,1,1);
UPDATE event_cursor SET high_water=1;
INSERT INTO events VALUES (1,(11 << 32) | 42,1,1,'create','run','ready',0);
PRAGMA user_version=4;
