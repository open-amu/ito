-- A verified writer, two payloads and one padding slot. The first selection
-- covers file 11. Old events were pruned before the control was sent.
INSERT INTO principals VALUES(1,1,1);
INSERT INTO tasks(task_id,source_id,output_id,desired,control_version,revision,updated_seq)
VALUES(1,2,3,'run',1,2,2);
INSERT INTO executions VALUES(4,1,1,5,6,1);
INSERT INTO claims VALUES(3,1,4);
INSERT INTO outbox(execution_id,kind,state) VALUES(4,'create','ready');
INSERT INTO attempts(execution_id,attempt,effect_id,generation,instance_id,instance_epoch,ordinal,
                     dispatch_revision,dispatch_control_version)
VALUES(4,1,1,1,5,6,1,2,1);
UPDATE outbox SET state='dispatching',last_attempt=1 WHERE effect_id=1;
INSERT INTO bindings(binding_id,execution_id,attempt,instance_id,instance_epoch)
VALUES(7,4,1,5,6);
INSERT INTO evidence(execution_id,attempt,source,source_id,kind,binding_id)
VALUES(4,1,'projection',3,'bound',7);
UPDATE outbox SET state='confirmed',result='applied',binding_id=7 WHERE effect_id=1;
INSERT INTO file_manifests VALUES(4,x'00000000000000000000000000000001',x'00000000000000000000000000000002',1);
INSERT INTO artifacts VALUES(4,0,'boundary','boundary','boundary',x'00000000000000000000000000000003');
INSERT INTO file_claims SELECT execution_id,ordinal,file_token,container_token
FROM artifacts JOIN file_manifests USING(execution_id);
INSERT INTO operations VALUES(1,1,1,'create'),(2,1,1,'select');
INSERT INTO content_layouts VALUES(4,7,8,
    x'0000000000000004000000000000000b000000000000000300000000000000000000000000000001000000000000000c0000000000000005');
INSERT INTO selections VALUES(4,8,1,2,1);
INSERT INTO payloads VALUES(4,x'000000000000000b',x'00000000000000000000000000000004');
INSERT INTO payload_claims SELECT execution_id,file_token FROM payloads;
INSERT INTO selection_members VALUES(4,1,x'000000000000000b');
INSERT INTO selection_heads VALUES(4,1,1,NULL,0,0);
UPDATE tasks SET control_version=2,revision=4,updated_seq=4;
UPDATE event_cursor SET high_water=4,retained_after=4;
