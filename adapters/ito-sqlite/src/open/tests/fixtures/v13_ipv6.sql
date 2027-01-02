-- This application requested direct TCP and IPv6 before the listener
-- requirement changed. Both copies of the preparation still deny IPv6.
UPDATE network_policy SET network_version=2,capabilities=8193,
    connection_limit=8,download_limit=65536,upload_limit=8192;
INSERT INTO network_sessions(
    binding_id,slot,store_epoch,sequence,phase,task_revision,control_version,
    network_version,capabilities,connection_limit,download_limit,upload_limit,
    metered,low_battery,paused,switching,
    build_mask,driver_mask,probe_mask,source_mask,user_mask,privacy,output_authorized,
    decision,target_mask,explicit_peers,stage,session_mask,overlap_mask)
VALUES (18,'origin',11,1,'pending',1,1,
        2,8193,8,65536,8192,0,0,0,0,8193,8193,8193,8193,8193,'public',1,
        X'000101010101010101010101010f01',1,1,'prepare',0,0),
       (18,'latest',11,1,'pending',1,1,
        2,8193,8,65536,8192,0,0,0,0,8193,8193,8193,8193,8193,'public',1,
        X'000101010101010101010101010f01',1,1,'prepare',0,0);
