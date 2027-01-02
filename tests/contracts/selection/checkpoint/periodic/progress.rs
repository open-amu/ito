//! Only a new completion verdict can interrupt the running seal cadence.
//! Count the physical fences as well as the durable changes.

use super::*;
use ito_domain::{Completion, SelectionProgress};
use ito_ports::{
    checkpoint::{Capture, CheckpointDriver, DriverFormat, RecheckPage, RecheckScan},
    session::DriverSession,
    store::History,
};
use std::cell::Cell;

struct RunningPicker {
    binding: Binding,
    format: DriverFormat,
    verified: Cell<u64>,
    fences: Cell<u32>,
}

impl DriverSession for RunningPicker {
    fn session(&self) -> Session {
        self.binding.attempt.execution.session
    }
}

impl CheckpointDriver for RunningPicker {
    fn format(&self) -> &DriverFormat {
        &self.format
    }

    fn capture(
        &self,
        _: History,
        binding: Binding,
        choice: &Selection,
        flush: bool,
    ) -> Result<Capture, StoreFailure> {
        assert_eq!(binding, self.binding);
        assert!(!flush);
        let count = choice.manifest().piece_count();
        Ok(Capture {
            format: self.format.clone(),
            verified: (0..count)
                .map(|index| index < self.verified.get())
                .collect(),
            downloaded_bytes: self.verified.get(),
            uploaded_bytes: 0,
            active_ms: 0,
            needs_recheck: false,
        })
    }

    fn capture_running(
        &self,
        history: History,
        binding: Binding,
        choice: &Selection,
    ) -> Result<Capture, StoreFailure> {
        self.fences.set(self.fences.get() + 1);
        self.capture(history, binding, choice, false)
    }

    fn restart_cursor(
        &self,
        _: History,
        _: Binding,
        _: &Selection,
    ) -> Result<ito_ports::checkpoint::RecheckCursor, StoreFailure> {
        panic!("running writer")
    }

    fn recheck(
        &self,
        _: History,
        _: Binding,
        _: &Selection,
        _: &RecheckScan,
    ) -> Result<RecheckPage, StoreFailure> {
        panic!("running writer")
    }
}

#[test]
fn sixty_increasing_incomplete_samples_leave_the_next_seal_to_the_timer() {
    let trial = Trial::new();
    let host = &trial.host;
    let manifest_id = ManifestId::new(71).expect("manifest");
    let payload = LayoutEntry::Payload {
        file_id: file(7),
        bytes: 100,
    };
    let layout = FileManifest::new(manifest_id, 1, &[payload]).expect("one byte per piece");
    let choice = Selection::new(&layout, manifest_id, &[file(7)]).expect("one file");
    verify_selection(
        host,
        &trial.root,
        &trial.driver,
        trial.request(2),
        trial.input(choice),
        Ok,
    );
    let binding = trial.binding;
    let picker = RunningPicker {
        binding,
        format: DriverFormat::new("test/1").expect("format"),
        verified: Cell::new(38),
        fences: Cell::default(),
    };
    let clock = Clock::default();
    let worker = Checkpoints::new(
        host.store.as_ref(),
        host.history,
        &picker,
        &host.scheduler,
        &clock,
    );
    let progress =
        |bytes| SelectionProgress::new(Completion::Incomplete, bytes, 100).expect("partial");
    assert!(matches!(
        worker.periodic(binding),
        Ok(Periodic::Captured(_))
    ));
    let sealed = trial.snapshot();
    assert_eq!(sealed.progress(), Some(progress(38)));
    let totals = trial.db.totals();
    for step in 1..=60 {
        clock.set(step * 490);
        picker.verified.set(38 + step);
        let sample = worker.record_completion(binding).expect("live picker");
        assert_eq!(sample.serial, sealed.checkpoint_serial());
        assert_eq!(sample.progress, progress(38 + step));
        assert_eq!(picker.fences.get(), 1);
    }
    assert_eq!(trial.snapshot(), sealed);
    assert_eq!(trial.db.totals(), totals);
    clock.set(30_000);
    assert!(matches!(
        worker.periodic(binding),
        Ok(Periodic::Captured(_))
    ));
    let next = trial.snapshot();
    assert_eq!(picker.fences.get(), 2);
    assert_eq!(next.progress(), Some(progress(98)));
    assert_eq!(next.revision().get(), sealed.revision().get() + 1);
    assert_eq!(next.control_version(), sealed.control_version());
    assert_eq!(trial.db.totals().events, totals.events + 1);
}
