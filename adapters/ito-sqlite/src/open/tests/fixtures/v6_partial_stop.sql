-- A third stop has seen the final page only. The other two actions retain
-- their v5 identities, including the imported stop and the drained writer.
INSERT INTO attempts(execution_id,attempt,effect_id,generation,instance_id,instance_epoch,ordinal)
VALUES (1,14,5,1,5,6,1);
UPDATE outbox SET state='confirmed',result='applied',last_attempt=14 WHERE effect_id=5;
INSERT INTO control_actions(control_id,issued_epoch,execution_id,binding_id,kind,state,stop_attempt,child_count)
VALUES (3,11,1,11,'stop','stopping',14,3);
INSERT INTO control_children VALUES (3,55,9,1,1,0,2);
UPDATE sqlite_sequence SET seq=80 WHERE name='control_actions';

-- Both creates are older than the retained log. The remove event is still
-- visible. The largest assigned operation is no longer in the table.
INSERT INTO principals VALUES (3,1,1);
INSERT INTO operations VALUES (21,1,3,'create'), (22,2,3,'create'), (23,1,3,'remove');
UPDATE sqlite_sequence SET seq=64 WHERE name='operations';
INSERT INTO receipts VALUES
    (7,3,5,19,11,200,1,X'0100000000000000010000000000000001',21,1,1,1,1),
    (7,3,6,19,11,200,1,X'0100000000000000020000000000000002',22,2,1,1,2),
    (7,3,7,19,11,200,1,X'0200000000000000010000000000000001',23,1,2,9,11);
UPDATE events SET recorded_at=100+seq;
DELETE FROM events WHERE seq<=7;

-- The second create reserved a physical group. It has no selection history.
INSERT INTO file_manifests VALUES
    (2,X'00000000000000000000000000000001',X'00000000000000000000000000000002',1);
INSERT INTO artifacts VALUES
    (2,0,'payload.bin','payload.bin','payload',X'00000000000000000000000000000003');
INSERT INTO file_claims VALUES
    (2,0,X'00000000000000000000000000000003',X'00000000000000000000000000000002');
PRAGMA user_version=6;
