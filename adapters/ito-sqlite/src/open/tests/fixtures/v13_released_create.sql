-- One live checkpointed task and one released, unanswered create. Neither
-- the original request nor the confirmed selection recorded an info-hash.
INSERT INTO create_exits VALUES ((11 << 32) | 44,1,11,9,'release');
UPDATE tasks SET released=1,revision=5,updated_seq=19 WHERE output_id=5;
DELETE FROM claims WHERE output_id=5;
UPDATE inventories SET status='cancelled';
UPDATE event_cursor SET high_water=19;
INSERT INTO events(seq,task_id,revision,control_version,kind,desired,creation,frozen,released,recorded_at)
VALUES (19,(11 << 32) | 44,5,2,'released','removed','uncertain',0,1,119);
PRAGMA user_version=13;
