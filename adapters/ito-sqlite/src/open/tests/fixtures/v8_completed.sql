-- Complete v8_rechecking.sql on the replacement writer. Keep both format-1
-- samples from that writer and the checkpoint named by its restart.
INSERT INTO checkpoints VALUES (
   (11 << 32) | 43,1,11,18,1,1,'fixture/1',
   X'A06B77EB1391717A91296A5357256ABE86D3FE4666B71D46DF4B4B803AD03984',2,X'02',0,
   X'00000000000000010000000000000000000000000000000000000000000000000000000000000000000000000000000007',
   X'EC65C406F5F23B203E01CA079D371CA0EC16BB2B5C5AA044779A022B7D64C198'
), (
   (11 << 32) | 43,2,11,18,1,1,'fixture/1',
   X'A06B77EB1391717A91296A5357256ABE86D3FE4666B71D46DF4B4B803AD03984',2,X'03',0,
   X'00000000000000020000000000004000000000000000000000000000000040000000000000000000000000000000000007',
   X'9AC97BB08A9D6558A329263D6AB14DE0D090363CDFF8E0318B870F956CEC0C5F'
);
UPDATE tasks SET revision=14,updated_seq=14,checkpoint_serial=2;
UPDATE event_cursor SET high_water=14;
INSERT INTO events(seq,task_id,revision,control_version,kind,desired,creation,frozen,paused,
                   recorded_at,manifest_id,latest_selection_version,selection_version,selection_status)
VALUES (13,(11 << 32) | 42,13,3,'checkpoint','paused','bound',0,1,113,71,1,1,'confirmed'),
       (14,(11 << 32) | 42,14,3,'checkpoint','paused','bound',0,1,114,71,1,1,'confirmed');
