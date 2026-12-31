//! Every historical generation must fit, even when all use the same manifest.

use super::*;

#[test]
fn one_extra_execution_or_one_extra_retained_byte_refuses_the_whole_inventory() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE executions(execution_id INTEGER PRIMARY KEY,task_id,generation,instance_id,instance_epoch);
         WITH RECURSIVE counts(n) AS (VALUES (1) UNION ALL SELECT n+1 FROM counts WHERE n<1024)
         INSERT INTO executions SELECT n,1,n,1,n FROM counts;
         CREATE VIEW file_manifests AS
           SELECT execution_id,X'00000000000000000000000000000001' AS root_token,
             X'00000000000000000000000000000002' AS container_token,1 AS file_count FROM executions;
         CREATE TABLE artifacts(execution_id INTEGER PRIMARY KEY,ordinal,path,comparison_key,kind,file_token);
         INSERT INTO artifacts SELECT execution_id,0,'x','x','payload',
           X'00000000000000000000000000000003' FROM executions;",
    )?;
    let sample = entries(&db)?;
    assert_eq!(sample.len(), 1024);
    let capacity = sample[&1].manifest.artifacts.capacity();
    let width = (1024 - capacity * size_of::<Artifact>()) / 2;
    let mut path = "x".repeat(width);
    path.replace_range(width / 2..=width / 2, "/");
    db.execute("UPDATE artifacts SET path=?1, comparison_key=?1", [path])?;
    assert_eq!(entries(&db)?.len(), 1024);
    db.execute(
        "UPDATE artifacts SET comparison_key=path||'y' WHERE execution_id=1024",
        [],
    )?;
    assert!(matches!(entries(&db), Err(StoreError::OutOfRange)));
    db.execute("UPDATE artifacts SET path='x',comparison_key='x'", [])?;
    db.execute("INSERT INTO executions VALUES(1025,1,1025,1,1025)", [])?;
    assert!(matches!(entries(&db), Err(StoreError::OutOfRange)));
    Ok(())
}
