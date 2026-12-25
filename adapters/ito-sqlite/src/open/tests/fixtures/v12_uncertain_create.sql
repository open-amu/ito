-- Another output is still held after the host lost its create reply.
-- The user removed the task, but no binding or non-execution was observed.
UPDATE identity_sequence SET serial=44;
INSERT INTO tasks(task_id,source_id,output_id,desired,control_version,revision,updated_seq)
VALUES ((11 << 32) | 44,4,5,'run',1,1,15);
INSERT INTO executions VALUES ((11 << 32) | 44,(11 << 32) | 44,1,6,8,1);
INSERT INTO claims VALUES (5,(11 << 32) | 44,(11 << 32) | 44);
INSERT INTO file_manifests VALUES
    ((11 << 32) | 44,X'00000000000000000000000000000001',X'00000000000000000000000000000005',1);
INSERT INTO artifacts VALUES
    ((11 << 32) | 44,0,'edge','edge','boundary',X'00000000000000000000000000000006');
INSERT INTO file_claims VALUES
    ((11 << 32) | 44,0,X'00000000000000000000000000000006',X'00000000000000000000000000000005');
INSERT INTO outbox(effect_id,execution_id,kind,state) VALUES (3,(11 << 32) | 44,'create','ready');
UPDATE tasks SET revision=2,updated_seq=16 WHERE output_id=5;
INSERT INTO attempts(execution_id,attempt,effect_id,generation,instance_id,instance_epoch,ordinal,
                     dispatch_revision,dispatch_control_version)
VALUES ((11 << 32) | 44,1,3,1,6,8,1,2,1);
UPDATE outbox SET state='dispatching',last_attempt=1 WHERE effect_id=3;
UPDATE attempts SET was_uncertain=1 WHERE effect_id=3;
UPDATE outbox SET state='uncertain' WHERE effect_id=3;
UPDATE tasks SET desired='removed',control_version=2,revision=4,updated_seq=18 WHERE output_id=5;
INSERT INTO inventories(execution_id,attempt,status,revision) VALUES ((11 << 32) | 44,1,'pending',4);
INSERT INTO operations VALUES (67,(11 << 32) | 44,3,'create'),(68,(11 << 32) | 44,3,'remove');
INSERT INTO receipts VALUES
    (7,3,8,19,11,200,1,X'0100000000000000040000000000000005',67,(11 << 32) | 44,1,1,15),
    (7,3,9,19,11,200,1,X'020000000B0000002C0000000000000001',68,(11 << 32) | 44,2,4,18);
UPDATE event_cursor SET high_water=18;
INSERT INTO events(seq,task_id,revision,control_version,kind,desired,creation,frozen,recorded_at)
VALUES (15,(11 << 32) | 44,1,1,'create','run','ready',0,115),
       (16,(11 << 32) | 44,2,1,'dispatch','run','dispatching',0,116),
       (17,(11 << 32) | 44,3,1,'uncertain','run','uncertain',0,117),
       (18,(11 << 32) | 44,4,2,'remove','removed','uncertain',0,118);
PRAGMA user_version=12;
