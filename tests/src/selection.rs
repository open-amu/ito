//! Reusable assertions for any managed selection driver. The caller supplies
//! its own source, metadata fixture and bounded alert or inspection pump.

use crate::Host;
use ito_domain::{SelectionStatus, Task};
use ito_fs::{PayloadHandle, Root};
use ito_ports::{
    acceptance::{Receipt, Request},
    control::{Progress, SelectionDriver},
    files::SelectionInput,
};
use ito_runtime::WorkerError;

/// Exercise the real host path without relying on fake-driver internals.
/// The pump must either finish the original action or fail within its budget.
/// The test owns the host, driver, and storage until explicit shutdown.
pub fn verify_selection<D: SelectionDriver<PayloadHandle>>(
    host: &Host,
    root: &Root,
    driver: &D,
    request: Request,
    input: SelectionInput,
    pump: impl FnOnce(Progress) -> Result<Progress, WorkerError>,
) -> (Receipt, Task) {
    let ito_ports::files::SelectionOrigin::Writer(binding) = input.origin() else {
        panic!("a bound selection requires a writer")
    };
    let task = binding.attempt.execution.task;
    let key = input.choice().key();
    let before = host.snapshot(request.scope, task);
    let receipt = host
        .files(root)
        .select(request.clone(), input.clone())
        .expect("durable reservation");
    let pending = host.snapshot(request.scope, task);
    assert_eq!(pending.selection(), Some(SelectionStatus::Pending(key)));
    assert_eq!(pending.revision().get(), before.revision().get() + 1);
    assert_eq!(
        pending.control_version().get(),
        before.control_version().get() + 1
    );
    assert_eq!(pending.control_version(), receipt.control_version);
    assert_eq!(pending.revision(), receipt.revision);
    assert_eq!(host.files(root).select(request.clone(), input), Ok(receipt));
    let worker = host.controls(driver);
    let step = worker
        .drive_selection(binding, root)
        .expect("one send grant");
    assert_eq!(pump(step), Ok(Progress::Applied));
    let confirmed = host.snapshot(request.scope, task);
    assert_eq!(confirmed.selection(), Some(SelectionStatus::Confirmed(key)));
    assert_eq!(confirmed.control_version(), pending.control_version());
    assert_eq!(confirmed.revision().get(), pending.revision().get() + 1);
    assert_eq!(worker.drive_selection(binding, root), Ok(Progress::Idle));
    (receipt, confirmed)
}
