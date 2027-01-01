//! Exercise a managed admission through a real confirmed selection and
//! checkpoint so both live and post-retirement reads use the same facts.

use super::*;
use ito_domain::{CheckpointSerial, Selection, SharingSample, SharingStats};
use ito_ports::checkpoint::{Capture, Checkpoint, DriverFormat, MeterBaseline};

pub(super) fn confirmed(store: &SqliteStore, task: &Task) -> Result<Task> {
    let bound = bind(store, dispatch(store, task)?.next())?;
    let epoch = store.history().epoch.get();
    store.writer.transact(move |db| {
        let choice = initial(Start::Run).input.choice().clone();
        let flags = choice.priorities(choice.manifest()).expect("flags");
        let readback = choice.confirm(choice.manifest(),choice.selection_version(),&flags).expect("readback");
        let binding = bound.writers().bindings().next().expect("live");
        db.execute(
            "INSERT INTO control_actions(issued_epoch,execution_id,binding_id,kind,state,manifest_id,selection_version)
             VALUES(?1,?2,?3,'select','applied',?4,?5)",
            [epoch,bound.execution().id.get(),binding.id.get(),choice.manifest_id().get(),choice.selection_version().get()]
        )?;
        selection_reply(db,&bound,binding,&readback)
    })?;
    current(store, task)
}

pub(super) fn snapshot(serial: u64, binding: Binding, choice: &Selection) -> Checkpoint {
    let stats = SharingStats::new(SharingSample {
        binding,
        monotonic_ms: serial,
        downloaded_bytes: 1,
        uploaded_bytes: 0,
    });
    Checkpoint::new(
        CheckpointSerial::new(serial).expect("serial"),
        binding,
        choice.clone(),
        Capture {
            format: DriverFormat::new("fixture/1").expect("format"),
            verified: vec![true, false],
            downloaded_bytes: 1,
            uploaded_bytes: 0,
            active_ms: 0,
            needs_recheck: false,
        },
        MeterBaseline::Open(stats),
    )
    .expect("capture")
}
