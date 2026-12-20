//! A backup can predate a live writer. Survey the surviving driver without
//! using the backup as a list of possible attempts.

use ito_contracts::{Database, fake};
use ito_ports::acceptance::EngineService;
use ito_runtime::WorkerError;

use super::{driver::Writer, stop};

#[test]
fn a_writer_started_after_the_backup_blocks_redispatch_until_independently_retired() {
    let original = Database::temporary();
    let backup = Database::temporary();
    let host = original.create();
    let writer_root = tempfile::tempdir().expect("writer directory");
    let writer = Writer::start(host.session, writer_root.path());
    let request = host.client(1).create(10, 20, 30);
    let task = host.service.submit(request).expect("create").task;
    host.store
        .backup(&backup.path())
        .expect("back up ready task");
    let lost = host
        .delivery(&writer)
        .dispatch(task)
        .expect("writer in lost history");
    host.close();

    let restored = backup.restore();
    let client = restored.client(1);
    assert!(
        !restored
            .recovery(&writer)
            .verify_restore()
            .expect("survey finds live writer")
    );
    assert!(restored.snapshot(client.scope, task).frozen_after_restore());
    assert_eq!(
        restored.delivery(&writer).dispatch(task),
        Err(WorkerError::RecoveryRequired)
    );
    assert_eq!(writer.calls(), 1);
    assert_eq!(backup.totals().claims, 1);
    stop::assert_open(
        writer_root.path(),
        restored.snapshot(client.scope, task).download().output,
        0,
    );

    assert_eq!(writer.request(&format!("retire {}", fake::key(lost))), "ok");
    assert!(
        restored
            .recovery(&writer)
            .verify_restore()
            .expect("complete empty survey")
    );
    assert!(!restored.snapshot(client.scope, task).is_frozen());
    // A refusal here keeps the original user's files intact.
    assert_eq!(writer.request("reject"), "ok");
    let fresh = restored
        .delivery(&writer)
        .dispatch(task)
        .expect("new attempt");
    assert_eq!(lost.execution, fresh.execution);
    assert!(fresh.number.get() > lost.number.get());
    assert_eq!(writer.calls(), 2);
}
