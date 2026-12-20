-- Stop 1 was adopted at v5. Its sealed children arrived in reverse lifetime
-- order and one still holds a handle. Stop 2 has already retired its writer.
UPDATE control_actions SET child_count=2 WHERE control_id=1;
INSERT INTO attempts(execution_id,attempt,effect_id,generation,instance_id,instance_epoch,ordinal)
VALUES (1,13,4,1,5,6,1);
UPDATE outbox SET state='confirmed',result='applied',last_attempt=13 WHERE effect_id=4;
INSERT INTO control_actions(control_id,issued_epoch,execution_id,binding_id,kind,state,stop_attempt,child_count)
VALUES (2,11,1,10,'stop','drained',13,1);
INSERT INTO control_children(control_id,lifetime,native_id,stopped,closed,detached)
VALUES (1,82,4,1,0,0), (1,41,5,1,1,1), (2,82,4,1,1,1);
UPDATE bindings SET active=0 WHERE binding_id=10;
