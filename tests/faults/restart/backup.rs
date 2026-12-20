//! A backup can predate a live writer. Survey the surviving driver without
//! using the backup as a list of possible attempts.

use ito_contracts::{Database, fake};
use ito_domain::{Binding, BindingId, OutputId};
use ito_ports::{
    driver::{DriverSession, LiveWriter, ProfileInventory, RecoverySurvey},
    service::{EngineService, History},
};
use ito_runtime::{DeliveryError, Dispatcher};

use super::{driver::Writer, stop};

impl RecoverySurvey for Writer {
    fn survey(&self, history: History) -> Option<ProfileInventory> {
        let reply = self.request("survey");
        let fields = reply.split_ascii_whitespace().collect::<Vec<_>>();
        let writers = match fields.as_slice() {
            ["empty"] => Vec::new(),
            ["live", key, id, output] => vec![LiveWriter {
                binding: Binding {
                    attempt: fake::decode_attempt(key)?,
                    id: BindingId::new(id.parse().ok()?)?,
                },
                output: OutputId::new(output.parse().ok()?)?,
                paused: false,
            }],
            _ => return None,
        };
        Some(ProfileInventory {
            history,
            sessions: vec![self.session()],
            writers,
        })
    }
}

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
    let lost = Dispatcher::new(host.store.clone(), host.history)
        .dispatch(task, &writer)
        .expect("writer in lost history");
    host.close();

    let restored = backup.restore();
    let client = restored.client(1);
    let dispatcher = Dispatcher::new(restored.store.clone(), restored.history);
    assert!(
        !dispatcher
            .verify_restore(&writer)
            .expect("survey finds live writer")
    );
    assert!(restored.snapshot(client.scope, task).frozen_after_restore());
    assert_eq!(
        dispatcher.dispatch(task, &writer),
        Err(DeliveryError::RecoveryRequired)
    );
    assert_eq!(writer.calls(), 1);
    assert_eq!(backup.totals().claims, 1);
    stop::assert_open(writer_root.path(), 0);

    assert_eq!(writer.request(&format!("retire {}", fake::key(lost))), "ok");
    assert!(
        dispatcher
            .verify_restore(&writer)
            .expect("complete empty survey")
    );
    assert!(!restored.snapshot(client.scope, task).is_frozen());
    // A refusal here keeps the original user's files intact.
    assert_eq!(writer.request("reject"), "ok");
    let fresh = dispatcher.dispatch(task, &writer).expect("new attempt");
    assert_eq!(lost.execution, fresh.execution);
    assert!(fresh.number.get() > lost.number.get());
    assert_eq!(writer.calls(), 2);
}
