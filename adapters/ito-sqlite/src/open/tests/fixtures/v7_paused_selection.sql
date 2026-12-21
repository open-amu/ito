-- Continue the v4 accepted creation after installing the v7 schema.
-- One managed binding has confirmed its selection and a subsequent pause.
-- No checkpoint or authorization for a different execution exists in v7.
INSERT INTO file_manifests VALUES
    ((11 << 32) | 42,X'00000000000000000000000000000001',X'00000000000000000000000000000002',1);
INSERT INTO artifacts VALUES
    ((11 << 32) | 42,0,'edge','edge','boundary',X'00000000000000000000000000000003');
INSERT INTO file_claims VALUES
    ((11 << 32) | 42,0,X'00000000000000000000000000000003',X'00000000000000000000000000000002');

UPDATE tasks SET revision=2,updated_seq=2;
INSERT INTO attempts(execution_id,attempt,effect_id,generation,instance_id,instance_epoch,ordinal,
                     dispatch_revision,dispatch_control_version)
VALUES ((11 << 32) | 42,1,1,1,5,6,1,2,1);
UPDATE outbox SET state='dispatching',last_attempt=1;
INSERT INTO bindings(binding_id,execution_id,attempt,instance_id,instance_epoch)
VALUES (17,(11 << 32) | 42,1,5,6);
INSERT INTO evidence(execution_id,attempt,source,source_id,kind,binding_id)
VALUES ((11 << 32) | 42,1,'projection',3,'bound',17);
UPDATE outbox SET state='confirmed',result='applied',binding_id=17;

INSERT INTO operations VALUES (65,(11 << 32) | 42,3,'select'),(66,(11 << 32) | 42,3,'pause');
INSERT INTO receipts VALUES
    (7,3,6,19,11,200,1,X'050000000B0000002A0000000000000001',65,(11 << 32) | 42,2,4,4),
    (7,3,7,19,11,200,1,X'030000000B0000002A0000000000000002',66,(11 << 32) | 42,3,6,6);

-- A 32 KiB payload at file ID 9 spans two 16 KiB pieces.
INSERT INTO content_layouts VALUES
    ((11 << 32) | 42,17,71,X'000000000000400000000000000000090000000000008000');
INSERT INTO selections VALUES ((11 << 32) | 42,71,1,65,1);
INSERT INTO payloads VALUES
    ((11 << 32) | 42,X'0000000000000009',X'00000000000000000000000000000004');
INSERT INTO payload_claims VALUES ((11 << 32) | 42,X'00000000000000000000000000000004');
INSERT INTO selection_members VALUES ((11 << 32) | 42,1,X'0000000000000009');
INSERT INTO selection_heads VALUES ((11 << 32) | 42,1,NULL,1,1,0);
INSERT INTO control_actions(control_id,issued_epoch,execution_id,binding_id,kind,state,manifest_id,selection_version)
VALUES (1,11,(11 << 32) | 42,17,'select','applied',71,1),
       (2,11,(11 << 32) | 42,17,'pause','applied',NULL,NULL);
UPDATE bindings SET paused=1 WHERE binding_id=17;
UPDATE tasks SET desired='paused',pause_requests=1,pause_changes=1,control_version=3,revision=7,updated_seq=7;

UPDATE event_cursor SET high_water=7;
INSERT INTO events(seq,task_id,revision,control_version,kind,desired,creation,frozen,paused,recorded_at,
                   manifest_id,latest_selection_version,selection_version,selection_status)
VALUES (2,(11 << 32) | 42,2,1,'dispatch','run','dispatching',0,0,102,NULL,NULL,NULL,NULL),
       (3,(11 << 32) | 42,3,1,'bound','run','bound',0,0,103,NULL,NULL,NULL,NULL),
       (4,(11 << 32) | 42,4,2,'select','run','bound',0,0,104,71,1,1,'pending'),
       (5,(11 << 32) | 42,5,2,'selection_confirmed','run','bound',0,0,105,71,1,1,'confirmed'),
       (6,(11 << 32) | 42,6,3,'pause','paused','bound',0,0,106,71,1,1,'confirmed'),
       (7,(11 << 32) | 42,7,3,'paused','paused','bound',0,1,107,71,1,1,'confirmed');
DELETE FROM events WHERE seq<=4;
PRAGMA user_version=7;
