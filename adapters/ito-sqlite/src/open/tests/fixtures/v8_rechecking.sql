-- A paused v8 writer captured the second piece of file 9. Its replacement
-- acquired the entire group, paused and confirmed the inherited selection.
-- A crash during the first recheck left it without a checkpoint of its own.
INSERT INTO checkpoints VALUES (
    (11 << 32) | 42,1,11,17,1,1,'fixture/1',
    X'B2BDCFE517E0D1952FAF2A386589BF3450398D368F2EDB129874036FA7AEBC4E',2,X'02',0,
    X'00000000000000340000000000004000000000000000000000000000000000000000000000000000000000000000000000',
    X'A6FE3736D06FEDD1390EA9C58A3A23FF91F79CA280600146B3AEB4D16836C426'
);
UPDATE identity_sequence SET serial=43;
UPDATE bindings SET active=0;
UPDATE executions SET active=0;
INSERT INTO executions VALUES ((11 << 32) | 43,(11 << 32) | 42,2,5,7,1);
INSERT INTO restarts VALUES ((11 << 32) | 43,(11 << 32) | 42,1,71,1);
DELETE FROM claims;
INSERT INTO claims VALUES (3,(11 << 32) | 42,(11 << 32) | 43);
INSERT INTO file_manifests SELECT (11 << 32) | 43,root_token,container_token,file_count FROM file_manifests;
INSERT INTO artifacts SELECT (11 << 32) | 43,ordinal,path,comparison_key,kind,file_token FROM artifacts;
INSERT INTO file_claims VALUES
    ((11 << 32) | 43,0,X'00000000000000000000000000000003',X'00000000000000000000000000000002');
INSERT INTO payloads SELECT (11 << 32) | 43,file_id,file_token FROM payloads;
INSERT INTO payload_claims VALUES ((11 << 32) | 43,X'00000000000000000000000000000004');

UPDATE tasks SET revision=9,updated_seq=9,pause_requests=0,pause_changes=0;
INSERT INTO outbox(execution_id,kind,state) VALUES ((11 << 32) | 43,'create','ready');
INSERT INTO attempts(execution_id,attempt,effect_id,generation,instance_id,instance_epoch,ordinal,
                     dispatch_revision,dispatch_control_version)
VALUES ((11 << 32) | 43,1,2,2,5,7,1,9,3);
UPDATE outbox SET state='dispatching',last_attempt=1 WHERE effect_id=2;
INSERT INTO bindings(binding_id,execution_id,attempt,instance_id,instance_epoch)
VALUES (18,(11 << 32) | 43,1,5,7);
INSERT INTO evidence(execution_id,attempt,source,source_id,kind,binding_id)
VALUES ((11 << 32) | 43,1,'projection',10,'bound',18);
UPDATE outbox SET state='confirmed',result='applied',binding_id=18 WHERE effect_id=2;

INSERT INTO content_layouts SELECT (11 << 32) | 43,18,manifest_id,layout FROM content_layouts;
INSERT INTO selections VALUES ((11 << 32) | 43,71,1,NULL,1);
INSERT INTO selection_members VALUES ((11 << 32) | 43,1,X'0000000000000009');
INSERT INTO selection_heads VALUES ((11 << 32) | 43,1,NULL,1,1,0);
INSERT INTO control_actions(control_id,issued_epoch,execution_id,binding_id,kind,state,manifest_id,selection_version)
VALUES (3,11,(11 << 32) | 43,18,'pause','applied',NULL,NULL),
       (4,11,(11 << 32) | 43,18,'select','applied',71,1);
UPDATE bindings SET paused=1 WHERE binding_id=18;
UPDATE tasks SET revision=12,updated_seq=12,pause_changes=1;

UPDATE event_cursor SET high_water=12;
INSERT INTO events(seq,task_id,revision,control_version,kind,desired,creation,frozen,paused,recorded_at,
                   manifest_id,latest_selection_version,selection_version,selection_status)
VALUES (8,(11 << 32) | 42,8,3,'checkpoint','paused','bound',0,1,108,71,1,1,'confirmed'),
       (9,(11 << 32) | 42,9,3,'restart','paused','dispatching',0,0,109,71,1,1,'pending'),
       (10,(11 << 32) | 42,10,3,'bound','paused','bound',0,0,110,71,1,1,'pending'),
       (11,(11 << 32) | 42,11,3,'paused','paused','bound',0,1,111,71,1,1,'pending'),
       (12,(11 << 32) | 42,12,3,'selection_confirmed','paused','bound',0,1,112,71,1,1,'confirmed');
PRAGMA user_version=8;
