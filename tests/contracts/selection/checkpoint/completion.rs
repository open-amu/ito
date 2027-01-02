//! Replay must report the progress of each seal, even after a later seal
//! replaced it. A snapshot must retain the answer after replay expires.

use super::*;
use ito_domain::{Completion, FileProgress, SelectionProgress};
use ito_ports::watch::{Filter, Retention, StatusKey, VisibleStatus};
use ito_runtime::{PickerSample, ServiceError, VerifiedBytes, Watch};
use std::num::NonZeroU16;

#[test]
fn a_new_seal_excludes_a_buffered_status_even_without_an_intent_or_writer_change() {
    let trial = installed();
    let host = &trial.host;
    let driver = Observer::new(&trial);
    let worker = host.checkpoints(&driver);
    let binding = trial.binding;
    driver.sharing.verified.set(Some([false, true, false]));
    assert!(matches!(
        worker.periodic(binding),
        Ok(ito_runtime::Periodic::Captured(_))
    ));
    let before = trial.snapshot();
    let buffered = StatusKey::from(&before);
    let scope = trial.client.scope;
    let watch = Watch::new(host.store.as_ref());
    let initial = watch
        .snapshot(scope, Filter::Task(buffered.task))
        .expect("snapshot")
        .into_view(scope)
        .expect("one task");
    let cursor = initial.cursor();
    let mut stream = watch
        .subscribe(scope, cursor, NonZeroU16::MIN)
        .expect("subscribe");
    let sample = worker.record_completion(binding).expect("live picker");
    assert_eq!(sample.progress.verified_bytes(), 4);
    assert_eq!(
        stream.visible_statuses(scope, &[buffered]),
        Ok(vec![VisibleStatus {
            key: buffered,
            record: initial.rows()[0].clone(),
        }])
    );

    // The checkpoint committed before the worker published a replacement
    // status. The durable batch must not be paired with the old sample.
    driver.sharing.verified.set(Some([false, true, true]));
    let sealed = worker.record_completion(binding).expect("seal");
    let after = trial.snapshot();
    assert_eq!(sealed.progress.verified_bytes(), 5);
    assert_eq!(before.execution(), after.execution());
    assert_eq!(before.control_version(), after.control_version());
    assert_eq!(after.revision().get(), before.revision().get() + 1);
    assert_eq!(stream.poll_batch(scope, Duration::ZERO), Ok(true));
    assert_eq!(stream.visible_statuses(scope, &[buffered]), Ok(Vec::new()));
    let fresh = StatusKey::from(&after);
    let statuses = stream
        .visible_statuses(scope, &[fresh, buffered])
        .expect("visible seal");
    let batch = stream
        .latest_batch(scope)
        .expect("authorized")
        .expect("seal");
    assert_eq!(batch.changes()[0].revision, after.revision());
    assert_eq!(batch.changes()[0].progress, Some(sealed.progress));
    assert_eq!(
        statuses,
        [VisibleStatus {
            key: fresh,
            record: batch.changes()[0].clone(),
        }]
    );
    assert_eq!(stream.last_applied(), cursor);
}

#[test]
fn a_disconnected_client_recovers_progress_by_cursor_or_by_snapshot_after_expiry() {
    let trial = installed();
    pause(&trial);
    let host = &trial.host;
    assert_eq!(
        host.controls(&trial.driver).drive(trial.binding),
        Ok(Progress::Applied)
    );
    let initial = trial.snapshot();
    let totals = trial.db.totals();
    let watch = Watch::new(host.store.as_ref());
    let scope = trial.client.scope;
    let view = || {
        watch
            .snapshot(scope, Filter::Task(initial.execution().task))
            .expect("snapshot")
            .into_view(scope)
            .expect("one task")
    };
    let mut local = view();
    let old = local.cursor();
    assert_eq!(local.rows()[0].progress, None);
    let mut pending = watch
        .subscribe(scope, old, NonZeroU16::MAX)
        .expect("first connection");

    // File 7 covers pieces 1 and 2. Two incomplete seals differ only
    // in verified bytes. The last seal adds an unselected piece.
    let progress = |verdict, bytes| SelectionProgress::new(verdict, bytes, 5).expect("coverage");
    let changes = [
        ([false, false, false], progress(Completion::Incomplete, 0)),
        ([false, true, false], progress(Completion::Incomplete, 4)),
        ([false, true, true], progress(Completion::WantedOnly, 5)),
        ([true, true, true], progress(Completion::AllVerified, 5)),
    ];
    let driver = Observer::new(&trial);
    let worker = host.checkpoints(&driver);
    let snapshots = changes.map(|(verified, expected)| {
        driver.sharing.verified.set(Some(verified));
        let saved = worker.capture(trial.binding).expect("seal");
        assert_eq!(saved.progress(), Ok(expected));
        assert_eq!(trial.snapshot().progress(), Some(expected));
        let snapshot = view();
        assert_eq!(snapshot.rows()[0].progress, Some(expected));
        snapshot
    });
    let settled = trial.snapshot();
    worker.capture(trial.binding).expect("unchanged sample");
    assert_eq!(driver.calls(), 5);
    assert_eq!(trial.snapshot(), settled);
    assert_eq!(settled.control_version(), initial.control_version());
    assert_eq!(settled.revision().get(), initial.revision().get() + 4);
    let mut expected = totals;
    expected.events += 4;
    assert_eq!(trial.db.totals(), expected);

    let unacknowledged = pending
        .next_batch(scope, Duration::ZERO)
        .expect("poll")
        .expect("seals");
    assert_eq!(unacknowledged.changes().len(), 4);
    assert_eq!(pending.last_applied(), old);
    pending.close();
    let mut resumed = watch
        .subscribe(scope, old, NonZeroU16::MIN)
        .expect("reconnect at the last acknowledgement");
    for (index, (_, expected)) in changes.into_iter().enumerate() {
        let batch = resumed
            .next_batch(scope, Duration::ZERO)
            .expect("poll")
            .expect("one historical seal");
        assert_eq!(batch.changes().len(), 1);
        let change = &batch.changes()[0];
        assert_eq!(change.progress, Some(expected));
        assert_eq!(change.sequence.get(), old.scanned() + index as u64 + 1);
        assert_eq!(
            change.revision.get(),
            initial.revision().get() + index as u64 + 1
        );
        local.apply(batch).expect("apply");
        assert_eq!(local, snapshots[index]);
        resumed.acknowledge(scope, local.cursor()).expect("save");
    }
    assert!(
        resumed
            .next_batch(scope, Duration::ZERO)
            .expect("caught up")
            .is_none()
    );
    resumed.close();
    assert_eq!(local, view());

    let policy = Retention {
        seconds: 0,
        bytes: 0,
    };
    let pruned = watch.prune(host.history, policy).expect("expire the log");
    assert_eq!(pruned.retained_after, local.cursor().scanned());
    expected.events = 0;
    assert_eq!(trial.db.totals(), expected);
    assert_eq!(
        watch.subscribe(scope, old, NonZeroU16::MIN).err(),
        Some(ServiceError::Storage(StoreFailure::CursorExpired))
    );
    let fresh = view();
    assert_eq!(
        fresh.rows()[0].progress,
        Some(progress(Completion::AllVerified, 5))
    );
    assert_eq!(fresh, local);
}

#[test]
fn only_a_new_complete_observation_forces_a_running_seal_inside_the_periodic_interval() {
    use ito_runtime::{Checkpoints, Periodic};
    let trial = installed();
    let host = &trial.host;
    let driver = Observer::new(&trial);
    let clock = Clock::default();
    let worker = Checkpoints::new(
        host.store.as_ref(),
        host.history,
        &driver,
        &host.scheduler,
        &clock,
    );
    let binding = trial.binding;
    driver.sharing.verified.set(Some([false, true, false]));
    assert!(matches!(
        worker.periodic(binding),
        Ok(Periodic::Captured(_))
    ));
    let partial = trial.snapshot();
    assert_eq!(partial.completion(), Some(Completion::Incomplete));
    let sample = |completion, bytes| PickerSample {
        serial: trial.snapshot().checkpoint_serial(),
        progress: SelectionProgress::new(completion, bytes, 5).expect("coverage"),
        files: [FileProgress {
            file_id: file(7),
            verified_bytes: Some(bytes),
        }]
        .into(),
        totals: ito_domain::SharingStats::rebuild(
            ito_domain::SharingSample {
                binding,
                monotonic_ms: 1,
                downloaded_bytes: 5,
                uploaded_bytes: 0,
            },
            5,
            0,
            0,
            Default::default(),
        )
        .expect("first sample")
        .totals(),
        needs_recheck: false,
    };
    assert_eq!(
        worker.record_completion(binding),
        Ok(sample(Completion::Incomplete, 4))
    );
    assert_eq!(driver.calls(), 2);
    assert_eq!(partial, trial.snapshot());

    driver.sharing.verified.set(Some([false, true, true]));
    clock.set(1);
    assert_eq!(
        worker.record_completion(binding),
        Ok(sample(Completion::WantedOnly, 5))
    );
    let done = trial.snapshot();
    assert_eq!(done.completion(), Some(Completion::WantedOnly));
    assert_eq!(done.revision().get(), partial.revision().get() + 1);
    assert_eq!(driver.calls(), 4);
    assert_eq!(
        worker.record_completion(binding),
        Ok(sample(Completion::WantedOnly, 5))
    );
    assert_eq!(driver.calls(), 5);
    assert_eq!(
        worker.periodic(binding),
        Ok(Periodic::Deferred(Duration::from_millis(29_999)))
    );
    assert_eq!(trial.snapshot(), done);
}

#[test]
fn a_newly_complete_observation_reports_only_the_fenced_picker_and_its_counters() {
    let trial = installed();
    let driver = Observer::new(&trial);
    let worker = trial.host.checkpoints(&driver);
    driver.before_fence.set(Some(|driver| {
        driver.sharing.verified.set(Some([true, false, true]));
        driver.sharing.suspect.set(true);
        driver.downloaded.set(19);
        driver.sharing.uploaded.set(7);
    }));
    let sample = worker.record_completion(trial.binding).expect("seal");
    assert_eq!(sample.progress.completion(), Completion::Incomplete);
    assert_eq!(
        &*sample.files,
        &[FileProgress {
            file_id: file(7),
            verified_bytes: Some(1)
        }]
    );
    assert_eq!(
        VerifiedBytes::from(sample.progress),
        VerifiedBytes {
            bytes: 1,
            wanted: 5
        }
    );
    assert_eq!(
        (
            sample.totals.downloaded_bytes(),
            sample.totals.uploaded_bytes()
        ),
        (19, 7)
    );
    assert!(sample.needs_recheck);
    assert_eq!(driver.calls(), 2);
    assert_eq!(trial.snapshot().completion(), Some(Completion::Incomplete));
    // No subsequent read can republish the pre-fence observation.
    assert_eq!(worker.record_completion(trial.binding), Ok(sample));
    assert_eq!(driver.calls(), 3);
}

#[test]
fn inherited_traffic_and_shared_pieces_are_counted_once_across_a_handoff() {
    use ito_runtime::Checkpoints;
    let (trial, saved) = restart::prepared();
    let host = &trial.host;
    let picker = Picker::replacement(&trial, saved.selection(), "test/2");
    let binding = restart::handoff(&trial, &picker);
    let clock = Clock::default();
    let mut worker = Checkpoints::new(
        host.store.as_ref(),
        host.history,
        &picker,
        &host.scheduler,
        &clock,
    );
    for _ in 0..6 {
        assert_eq!(worker.recheck(binding, None), Ok(false));
    }
    assert_eq!(worker.recheck(binding, None), Ok(true));
    let task = trial.snapshot();
    clock.set(100);
    picker.observation.set(Some((7, 3)));
    let sample = worker.record_completion(binding).expect("one read");
    assert_eq!(sample.progress.completion(), Completion::Incomplete);
    // Four verified bytes in piece 1 and one in the last piece.
    // Both chosen files in the missing piece 2 count just once.
    assert_eq!(
        VerifiedBytes::from(sample.progress),
        VerifiedBytes {
            bytes: 5,
            wanted: 9
        }
    );
    assert_eq!(
        sample.totals.downloaded_bytes(),
        saved.stats().downloaded_bytes() + 7
    );
    assert_eq!(sample.totals.uploaded_bytes(), 3);
    assert!(!sample.needs_recheck);
    assert_eq!(trial.snapshot(), task);
}

#[test]
fn an_empty_choice_counts_nothing_and_boundary_padding_counts_only_once() {
    let id = ManifestId::new(71).expect("manifest");
    let member = |n, bytes| LayoutEntry::Payload {
        file_id: file(n),
        bytes,
    };
    let manifest = FileManifest::new(
        id,
        4,
        &[
            member(5, 1),
            member(6, 1),
            LayoutEntry::Padding { bytes: 2 },
            member(7, 4),
            LayoutEntry::Padding { bytes: 4 },
            member(8, 12),
            member(9, 0),
            member(2, 1),
        ],
    )
    .expect("seven pieces");
    for (files, expected, completion, counts) in [
        (
            vec![file(9)],
            VerifiedBytes {
                bytes: 0,
                wanted: 0,
            },
            Completion::WantedOnly,
            vec![(file(9), Some(0))],
        ),
        (
            vec![file(5), file(6), file(7), file(2)],
            VerifiedBytes {
                bytes: 5,
                wanted: 9,
            },
            Completion::Incomplete,
            vec![
                (file(2), Some(1)),
                (file(5), Some(1)),
                (file(6), Some(1)),
                (file(7), Some(0)),
            ],
        ),
    ] {
        let trial = Trial::new();
        let choice = Selection::new(&manifest, id, &files).expect("wanted files");
        verify_selection(
            &trial.host,
            &trial.root,
            &trial.driver,
            trial.request(2),
            trial.input(choice.clone()),
            Ok,
        );
        pause(&trial);
        assert_eq!(
            trial.host.controls(&trial.driver).drive(trial.binding),
            Ok(Progress::Applied)
        );
        let mut picker = Picker::source(&trial, &choice);
        // Pieces 2 and 3 are pure padding or unselected payload.
        picker.retain_only([true, false, true, true, false, false, true]);
        let worker = trial.host.checkpoints(&picker);
        worker.capture(trial.binding).expect("paused seal");
        picker.observation.set(Some((5, 0)));
        let sample = worker
            .record_completion(trial.binding)
            .expect("observation");
        assert_eq!(VerifiedBytes::from(sample.progress), expected);
        assert_eq!(sample.progress.completion(), completion);
        assert!(
            sample
                .files
                .iter()
                .map(|row| (row.file_id, row.verified_bytes))
                .eq(counts)
        );
    }
}

#[test]
fn an_unfenced_completion_cannot_survive_a_failed_flush_or_an_intent_change() {
    let trial = installed();
    let driver = Observer::new(&trial);
    let worker = trial.host.checkpoints(&driver);
    let before = trial.snapshot();
    driver.failure.set(Some(StoreFailure::Busy));
    assert_eq!(
        worker.record_completion(trial.binding),
        Err(WorkerError::Storage(StoreFailure::Busy))
    );
    assert_eq!(driver.calls(), 2);
    assert_eq!(trial.snapshot(), before);
    driver.intercept(pause);
    assert_eq!(
        worker.record_completion(trial.binding),
        Err(WorkerError::Storage(StoreFailure::StalePlan))
    );
    assert_eq!(driver.calls(), 3);
    assert_eq!(trial.snapshot().completion(), None);
    assert_eq!(trial.host.scheduler.usage(), Ok(Capacity::default()));
}
