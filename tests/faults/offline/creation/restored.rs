//! A backup may predate the writer that the lost create started. Only a
//! survey of the whole profile lifts that hold, even with an exit proof.

use super::*;
use ito_domain::Desired;
use ito_ports::recovery::RecoveryStore;

#[test]
fn an_unanswered_create_restored_from_a_backup_releases_only_after_the_survey() {
    let Lost {
        db,
        dir,
        root,
        host,
        client,
        lost,
        driver,
        ..
    } = kill("create");
    let id = lost.attempt.execution.task;
    let original = lost.attempt.execution.session;
    let task = host.snapshot(client.scope, id);
    host.service
        .submit(client.remove(7, id, task.control_version()))
        .expect("remove");
    let backup = Database::temporary();
    host.store.backup(&backup.path()).expect("backup");
    driver.close().expect("close");
    host.close();

    let host = backup.restore();
    let client = host.client(1);
    let held = host.snapshot(client.scope, id);
    assert!(held.is_frozen());
    assert_eq!(held.desired(), Desired::Removed);
    let proof = exit::Exit::reaped(host.history, original);
    let layout = ManifestId::new(71).expect("layout");
    let (fresh, driver) = inheritance::successor(&host, &held, layout, &pieces::metadata());
    let worker = host.checkpoints(&driver);
    let release = || worker.release_after_exit(id, fresh, &root, &proof);
    assert_eq!(release(), Ok(false));
    assert_eq!(host.snapshot(client.scope, id), held);
    assert_eq!(backup.totals().claims, 1);
    let watermark = host.store.recovery_watermark(host.history);
    assert!(matches!(watermark, Ok(Some(_))));

    assert_eq!(host.recovery(&proof).verify_restore(), Ok(true));
    assert!(!host.snapshot(client.scope, id).is_frozen());
    assert_eq!(release(), Ok(true));
    let after = host.snapshot(client.scope, id);
    assert!(after.is_released());
    assert_eq!(backup.totals().claims, 0);
    drop(worker);
    let epoch = host.history.epoch;
    driver.close().expect("close");
    host.close();
    let host = backup.reopen_at(epoch);
    assert_eq!(host.snapshot(client.scope, id), after);
    host.close();
    root.close();
    drop(db);
    dir.close().expect("files");
}
