-- One paused writer has observed closure. The running writer activated
-- the old maximum of sixteen from a larger host budget.
UPDATE network_policy SET network_version=2,capabilities=1,
    connection_limit=500,download_limit=65536,upload_limit=8192;
INSERT INTO network_sessions(
    binding_id,slot,store_epoch,sequence,phase,task_revision,control_version,
    network_version,capabilities,connection_limit,download_limit,upload_limit,
    metered,low_battery,paused,switching,
    build_mask,driver_mask,probe_mask,source_mask,user_mask,privacy,output_authorized,
    decision,target_mask,explicit_peers,stage,session_mask,overlap_mask)
VALUES (18,'origin',11,1,'pending',12,3,
        2,1,500,65536,8192,0,0,0,0,1,1,1,1,1,'public',0,
        X'060101010101010101010101010101',0,0,'prepare',0,0),
       (18,'latest',11,1,'pending',12,3,
        2,1,500,65536,8192,0,0,0,0,1,1,1,1,1,'public',0,
        X'060101010101010101010101010101',0,0,'prepare',0,0),
       (19,'origin',11,2,'pending',6,2,
        2,1,500,65536,8192,0,0,0,0,1,1,1,1,1,'public',1,
        X'000101010101010101010101010101',1,1,'prepare',0,0),
       (19,'latest',11,2,'pending',6,2,
        2,1,500,65536,8192,0,0,0,0,1,1,1,1,1,'public',1,
        X'000101010101010101010101010101',1,1,'prepare',0,0);
UPDATE network_sessions SET phase='confirmed' WHERE slot='latest';
UPDATE network_sessions SET stage='activate',sequence=3,prepared_sequence=2,
    phase='pending',session_mask=1,session_connections=16,
    session_download=65536,session_upload=8192 WHERE binding_id=19 AND slot='latest';
UPDATE network_sessions SET phase='confirmed' WHERE binding_id=19 AND slot='latest';
