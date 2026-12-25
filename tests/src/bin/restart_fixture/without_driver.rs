//! Only the driver-free build can acknowledge this barrier. Discover the
//! lost call from the database without receiving a task or attempt key.

use ito_contracts::{Host, Offline, fake};
use ito_domain::{Creation, Desired};
use ito_fs::Root;
use ito_ports::{
    files::{FileRoot, FileStore},
    store::StoreFailure,
};
use ito_runtime::{Recovered, RecoveryState, WorkerError};
use std::{io, num::NonZeroU16, path::Path};

pub(super) fn run(path: &Path) {
    let host = Host::attach_after_kill(path);
    let mut lines = io::stdin().lines();
    let auth = lines.next().expect("command").expect("authorization");
    let scope = super::engine::client(&host, &auth).scope;
    let page = host
        .recovery(&Offline)
        .recover_page(None, NonZeroU16::MIN)
        .expect("recovery");
    let [Recovered { task, state }] = page.as_slice() else {
        panic!("expected one retained owner")
    };
    assert_eq!(state, &Ok(RecoveryState::DriverNotBuilt(host.session)));
    let task = *task;
    let pending = host.delivery(&Offline).pending(task).expect("pending");
    let [attempt] = pending.as_slice() else {
        panic!("expected one unresolved call")
    };
    let stalled = host.snapshot(scope, task);
    assert_eq!(stalled.execution(), attempt.execution);
    assert_eq!(stalled.creation(), Creation::Uncertain(attempt.number));
    assert_eq!(stalled.desired(), Desired::Removed);
    assert_eq!(stalled.revision().get(), 4);
    let root = Root::register(&path.with_extension("files"), scope.profile).expect("root");
    let group = host.store.manifest(host.history, task).expect("claimed");
    assert_eq!(
        host.delivery(&Offline).inventory(*attempt),
        Err(WorkerError::DriverNotBuilt(host.session))
    );
    assert_eq!(host.delivery(&Offline).pending(task), Ok(pending.clone()));
    assert_eq!(host.files(&root).release(task), Ok(false));
    assert!(matches!(root.write_handle(&group), Err(StoreFailure::Busy)));
    assert_eq!(host.snapshot(scope, task), stalled);
    super::send(&format!("pending {}", fake::key(*attempt)));
    assert!(lines.next().is_none());
}
