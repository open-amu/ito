-- Task 42 remains paused with a complete seal. Three more writers use the
-- same two-piece layout in different file groups. Earlier events were pruned.
CREATE TEMP TABLE writers(task_id,output_id,instance_id,binding_id,effect_id,operation_id,
                          first_seq,container,edge,payload);
INSERT INTO writers VALUES
    ((11 << 32) | 45,6,7,19,4,69,20,X'00000000000000000000000000000007',
        X'00000000000000000000000000000008',X'00000000000000000000000000000009'),
    ((11 << 32) | 46,7,8,20,5,71,25,X'0000000000000000000000000000000A',
        X'0000000000000000000000000000000B',X'0000000000000000000000000000000C'),
    ((11 << 32) | 47,8,9,21,6,73,30,X'0000000000000000000000000000000D',
        X'0000000000000000000000000000000E',X'0000000000000000000000000000000F');
UPDATE identity_sequence SET serial=47;
DELETE FROM events;
UPDATE event_cursor SET high_water=34,retained_after=34;
INSERT INTO tasks(task_id,source_id,output_id,desired,control_version,revision,updated_seq)
    SELECT task_id,4,output_id,'run',1,2,first_seq+1 FROM writers;
INSERT INTO executions SELECT task_id,task_id,1,instance_id,1,1 FROM writers;
INSERT INTO claims SELECT output_id,task_id,task_id FROM writers;
INSERT INTO file_manifests SELECT task_id,X'00000000000000000000000000000001',container,1 FROM writers;
INSERT INTO artifacts SELECT task_id,0,'edge','edge','boundary',edge FROM writers;
INSERT INTO file_claims SELECT task_id,0,edge,container FROM writers;
INSERT INTO task_metainfo(task_id,origin) SELECT task_id,'absent' FROM writers;
INSERT INTO outbox(effect_id,execution_id,kind,state) SELECT effect_id,task_id,'create','ready' FROM writers;
INSERT INTO attempts(execution_id,attempt,effect_id,generation,instance_id,instance_epoch,ordinal,
                     dispatch_revision,dispatch_control_version)
    SELECT task_id,1,effect_id,1,instance_id,1,1,2,1 FROM writers;
UPDATE outbox SET state='dispatching',last_attempt=1 WHERE effect_id BETWEEN 4 AND 6;
INSERT INTO bindings(binding_id,execution_id,attempt,instance_id,instance_epoch)
    SELECT binding_id,task_id,1,instance_id,1 FROM writers;
INSERT INTO evidence(execution_id,attempt,source,source_id,kind,binding_id)
    SELECT task_id,1,'projection',first_seq+2,'bound',binding_id FROM writers;
UPDATE outbox SET state='confirmed',result='applied',binding_id=effect_id+15 WHERE effect_id BETWEEN 4 AND 6;
INSERT INTO operations SELECT operation_id,task_id,3,'create' FROM writers;
INSERT INTO operations SELECT operation_id+1,task_id,3,'select' FROM writers;
INSERT INTO receipts VALUES
    (7,3,10,19,11,200,1,X'0100000000000000040000000000000006',69,(11 << 32) | 45,1,1,20),
    (7,3,11,19,11,200,1,X'050000000B0000002D0000000000000001',70,(11 << 32) | 45,2,4,23),
    (7,3,12,19,11,200,1,X'0100000000000000040000000000000007',71,(11 << 32) | 46,1,1,25),
    (7,3,13,19,11,200,1,X'050000000B0000002E0000000000000001',72,(11 << 32) | 46,2,4,28),
    (7,3,14,19,11,200,1,X'0100000000000000040000000000000008',73,(11 << 32) | 47,1,1,30),
    (7,3,15,19,11,200,1,X'050000000B0000002F0000000000000001',74,(11 << 32) | 47,2,4,33);
INSERT INTO content_layouts SELECT task_id,binding_id,71,X'000000000000400000000000000000090000000000008000' FROM writers;
INSERT INTO selections SELECT task_id,71,1,operation_id+1,1 FROM writers;
INSERT INTO payloads SELECT task_id,X'0000000000000009',payload FROM writers;
INSERT INTO payload_claims SELECT task_id,payload FROM writers;
INSERT INTO selection_members SELECT task_id,1,X'0000000000000009' FROM writers;
INSERT INTO selection_heads SELECT task_id,1,NULL,1,1,0 FROM writers;
INSERT INTO control_actions(issued_epoch,execution_id,binding_id,kind,state,manifest_id,selection_version)
    SELECT 11,task_id,binding_id,'select','applied',71,1 FROM writers;
UPDATE tasks SET control_version=2,revision=5,updated_seq=updated_seq+3 WHERE output_id BETWEEN 6 AND 8;
DROP TABLE temp.writers;

-- Only 45 is missing the second piece. All three new meters start at zero.
INSERT INTO checkpoints VALUES (
    (11 << 32) | 45,1,11,19,1,1,'fixture/1',
    X'C2DB791FD87744AD02C5FDCD80464EC51886DA8BC88D5AE452453CAF24F4C4DD',2,X'01',0,zeroblob(49),
    X'044C2401007FEEF8B694D8045D5DCFF46B93CF64D34CCD93E19FF7C216664AB2',NULL,NULL
), (
    (11 << 32) | 46,1,11,20,1,1,'fixture/1',
    X'DF3CAB9F1AA16F588FC1AFD801B10DDE448693B3B6ED07A8D396E20249DAC7C3',2,X'03',0,zeroblob(49),
    X'ED39366FF4784F22363E6D180E9D52A2D8794340FF385D553A4ED534216589EC',NULL,NULL
), (
    (11 << 32) | 47,1,11,21,1,1,'fixture/1',
    X'8FE433F6A784CE859FB2374FCFFDAE598A76AC4E04DE4018726ABBFF175112D0',2,X'03',0,zeroblob(49),
    X'150CC31A961118CC46520419A5184EECC6C5E4A89D9663DFBC9E8BBAF9863DD3',NULL,NULL
);
UPDATE tasks SET revision=6,updated_seq=output_id+29,checkpoint_serial=1 WHERE output_id BETWEEN 6 AND 8;

-- Task 46 yielded its slot without a new grant. Task 47 restarted and
-- inherited the last seal but the replacement create has no reply yet.
UPDATE identity_sequence SET serial=49;
UPDATE tasks SET revision=7,updated_seq=output_id+31 WHERE output_id IN (7,8);
UPDATE bindings SET active=0 WHERE binding_id IN (20,21);
UPDATE executions SET active=0 WHERE instance_id IN (8,9);
INSERT INTO executions VALUES
    ((11 << 32) | 48,(11 << 32) | 46,2,8,2,1),
    ((11 << 32) | 49,(11 << 32) | 47,2,9,2,1);
INSERT INTO retirements VALUES ((11 << 32) | 48,(11 << 32) | 46,7,2,'run',38,
    (11 << 32) | 46,(11 << 32) | 46,71,1,(11 << 32) | 46,1);
INSERT INTO restarts VALUES ((11 << 32) | 49,(11 << 32) | 47,1,71,1,(11 << 32) | 47);
DELETE FROM claims WHERE output_id IN (7,8);
INSERT INTO claims SELECT output_id,task_id,task_id+2 FROM tasks WHERE output_id IN (7,8);
INSERT INTO file_manifests SELECT execution_id+2,root_token,container_token,file_count
    FROM file_manifests WHERE execution_id IN ((11 << 32) | 46,(11 << 32) | 47);
INSERT INTO artifacts SELECT execution_id+2,ordinal,path,comparison_key,kind,file_token
    FROM artifacts WHERE execution_id IN ((11 << 32) | 46,(11 << 32) | 47);
INSERT INTO file_claims SELECT execution_id,ordinal,file_token,container_token
    FROM artifacts JOIN file_manifests USING(execution_id) WHERE execution_id IN ((11 << 32) | 48,(11 << 32) | 49);
INSERT INTO payloads SELECT execution_id+2,file_id,file_token
    FROM payloads WHERE execution_id IN ((11 << 32) | 46,(11 << 32) | 47);
INSERT INTO payload_claims SELECT execution_id,file_token
    FROM payloads WHERE execution_id IN ((11 << 32) | 48,(11 << 32) | 49);
UPDATE tasks SET checkpoint_serial=NULL WHERE output_id IN (7,8);
INSERT INTO outbox(effect_id,execution_id,kind,state) VALUES
    (7,(11 << 32) | 48,'create','ready'),(8,(11 << 32) | 49,'create','ready');
INSERT INTO attempts(execution_id,attempt,effect_id,generation,instance_id,instance_epoch,ordinal,
                     dispatch_revision,dispatch_control_version,restart_intent)
VALUES ((11 << 32) | 49,1,8,2,9,2,1,7,2,'run');
UPDATE outbox SET state='dispatching',last_attempt=1 WHERE effect_id=8;
UPDATE event_cursor SET high_water=39;
INSERT INTO events(seq,task_id,revision,control_version,kind,desired,creation,frozen,
                   manifest_id,latest_selection_version,selection_version,selection_status)
VALUES (35,(11 << 32) | 45,6,2,'checkpoint','run','bound',0,71,1,1,'confirmed'),
       (36,(11 << 32) | 46,6,2,'checkpoint','run','bound',0,71,1,1,'confirmed'),
       (37,(11 << 32) | 47,6,2,'checkpoint','run','bound',0,71,1,1,'confirmed'),
       (38,(11 << 32) | 46,7,2,'retire','run','ready',0,71,1,1,'pending'),
       (39,(11 << 32) | 47,7,2,'restart','run','dispatching',0,71,1,1,'pending');
PRAGMA user_version=14;
