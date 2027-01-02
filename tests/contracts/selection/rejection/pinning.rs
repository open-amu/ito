//! Permanent identity loss can retire an unsent choice. A transient error,
//! changed intent or concurrent send grant never proves non-application.

use super::*;
use crate::interleaved::{Interleaved, SyncPoint};
use ito_ports::{control::SelectionDriver, files::PayloadLease};
use std::{cell::Cell, fs};

fn three_files() -> Selection {
    let manifest_id = ManifestId::new(82).expect("manifest");
    let entries = [7, 11, 13].map(|number| LayoutEntry::Payload {
        file_id: file(number),
        bytes: 4,
    });
    let manifest = FileManifest::new(manifest_id, 4, &entries).expect("layout");
    Selection::new(&manifest, manifest_id, &[file(7)]).expect("first choice")
}

#[test]
fn a_missing_or_replaced_payload_retires_the_unsent_choice_and_keeps_its_claim() {
    for changed in [false, true] {
        for replaced in [false, true] {
            let mut t = Trial::new();
            let first = three_files();
            let selection = if changed {
                confirm(&t, 2, first.clone());
                replace(&first, &[file(7), file(11)])
            } else {
                first
            };
            let fallback = t.snapshot().selection();
            let request = t.request(3);
            let input = t.input(selection.clone());
            let receipt = t
                .host
                .files(&t.root)
                .select(request.clone(), input.clone())
                .expect("pending");
            let pending = t.snapshot();
            let (_, base, files) = t
                .host
                .store
                .selection_files(t.host.history, t.binding, selection.key())
                .expect("targets");
            let damaged = files.last().expect("last selected member");
            let path = t
                ._dir
                .path()
                .join(base.name())
                .join(&damaged.artifact.target.path);
            fs::remove_file(&path).expect("remove");
            if replaced {
                fs::write(&path, b"unmanaged").expect("different object");
            }
            let before = t.db.totals();
            let worker = t.host.controls(&t.driver);
            assert_eq!(
                worker.drive_selection(t.binding, &t.root),
                Err(StoreFailure::Unauthorized.into())
            );
            let rejected = assert_rejected(&t, &pending, fallback);
            assert_eq!(
                t.db.totals(),
                ito_contracts::Totals {
                    events: before.events + 1,
                    ..before
                }
            );
            assert_eq!(t.driver.sends.get(), usize::from(changed));
            assert_eq!(
                t.driver.probe(damaged.file_id),
                Err(StoreFailure::Unauthorized)
            );
            if changed {
                assert_eq!(t.driver.probe(file(7)), Ok(()));
            }
            let targets = selection.files().len() as u64;
            assert_eq!(t.counts(), (targets, targets, targets, u64::from(changed)));
            assert_eq!(t.host.files(&t.root).select(request, input), Ok(receipt));
            assert_idle(&t);
            t.host.close();
            t.host = t.db.reopen();
            assert_eq!(t.snapshot(), rejected);
            assert_idle(&t);
            // A new request for the same ID must never mint a fresh object.
            let retry = Selection::after_rejection(
                selection.manifest(),
                selection.key(),
                &[damaged.file_id],
            )
            .expect("new version");
            let totals = t.db.totals();
            assert_eq!(
                t.host.files(&t.root).select(t.request(6), t.input(retry)),
                Err(StoreFailure::Unauthorized.into())
            );
            assert_eq!(t.snapshot(), rejected);
            assert_eq!(t.db.totals(), totals);
            assert_eq!(t.counts(), (targets, targets, targets, u64::from(changed)));
            assert_eq!(t.driver.sends.get(), usize::from(changed));
            let next = replace(&selection, &[file(13)]);
            let confirmed = confirm(&t, 4, next);
            assert_eq!(t.counts(), (targets + 1, targets + 1, targets + 1, targets));
            if replaced {
                assert_eq!(fs::read(&path).expect("untouched"), b"unmanaged");
            } else {
                assert!(!path.try_exists().expect("not recreated"));
            }
            t.host
                .service
                .submit(
                    t.client
                        .remove(5, receipt.task, confirmed.control_version()),
                )
                .expect("remove");
            assert_eq!(
                t.host.controls(&t.driver).drive(t.binding),
                Ok(Progress::Drained)
            );
            assert_eq!(t.host.files(&t.root).release(receipt.task), Ok(true));
            assert_eq!(t.counts(), (targets + 1, targets + 1, 0, targets));
        }
    }
}

#[cfg(unix)]
#[test]
fn a_replaced_root_during_pinning_cannot_reject_the_pending_selection() {
    let t = Trial::new();
    let first = choice(&[file(7)]);
    t.host
        .files(&t.root)
        .select(t.request(2), t.input(first.clone()))
        .expect("pending");
    let pending = t.snapshot();
    let totals = t.db.totals();
    let counts = t.counts();
    let worker = t.host.controls(&t.driver);
    let original = t._dir.path();
    let away = ito_contracts::ManagedDir::new().expect("scratch");
    let saved = away.path().join("saved");
    for denied in [false, true] {
        let root = Interleaved {
            root: &t.root,
            interrupt: &|point| {
                assert_eq!(point, SyncPoint::BeforePin);
                fs::rename(original, &saved).expect("move original");
                ito_contracts::create_private_directory(original).expect("empty replacement");
                if denied {
                    // A later member audit can also fail under this root.
                    return Err(StoreFailure::Unauthorized);
                }
                Ok(())
            },
        };
        let result = worker.drive_selection(t.binding, &root);
        fs::remove_dir(original).expect("replacement still empty");
        fs::rename(&saved, original).expect("restore original");
        let expected = if denied {
            StoreFailure::Unavailable.into()
        } else {
            ito_runtime::WorkerError::PayloadPinUnavailable {
                binding: t.binding,
                selection: first.key(),
            }
        };
        assert_eq!(result, Err(expected));
        assert_eq!(t.snapshot(), pending);
        assert_eq!(t.db.totals(), totals);
        assert_eq!(t.counts(), counts);
        assert_eq!(t.driver.sends.get(), 0);
    }
    assert_eq!(
        worker.drive_selection(t.binding, &t.root),
        Ok(Progress::Applied)
    );
    assert_eq!(t.snapshot().confirmed_selection(), Some(first.key()));
    assert_eq!(t.driver.sends.get(), 1);
}

#[test]
fn transient_pin_errors_and_a_different_root_leave_the_same_choice_eligible() {
    let t = Trial::new();
    let first = choice(&[file(7)]);
    t.host
        .files(&t.root)
        .select(t.request(2), t.input(first.clone()))
        .expect("pending");
    let pending = t.snapshot();
    let totals = t.db.totals();
    let worker = t.host.controls(&t.driver);
    let (_directory, other) = ito_contracts::managed_root(t.host.history.profile);
    assert_eq!(
        worker.drive_selection(t.binding, &other),
        Err(StoreFailure::Unauthorized.into())
    );
    assert_eq!(t.snapshot(), pending);
    for failure in [
        StoreFailure::Busy,
        StoreFailure::Unavailable,
        StoreFailure::Unavailable,
    ] {
        let root = Interleaved {
            root: &t.root,
            interrupt: &|point| {
                assert_eq!(point, SyncPoint::BeforePin);
                Err(failure)
            },
        };
        let error = worker
            .drive_selection(t.binding, &root)
            .expect_err("no grant");
        if failure == StoreFailure::Unavailable {
            assert_eq!(
                error,
                ito_runtime::WorkerError::PayloadPinUnavailable {
                    binding: t.binding,
                    selection: first.key()
                }
            );
            assert_eq!(
                std::error::Error::source(&error).and_then(|e| e.downcast_ref::<StoreFailure>()),
                Some(&failure)
            );
            assert_eq!(
                error.to_string(),
                "payload pin unavailable, back off before retrying"
            );
        } else {
            assert_eq!(error, failure.into());
        }
        assert_eq!(t.snapshot(), pending);
        assert_eq!(t.db.totals(), totals);
        assert_eq!(t.counts(), (1, 1, 1, 0));
        assert_eq!(t.driver.sends.get(), 0);
        assert_eq!(worker.drive(t.binding), Ok(Progress::SelectionRequired));
    }
    assert_eq!(
        worker.drive_selection(t.binding, &t.root),
        Ok(Progress::Applied)
    );
    assert_eq!(
        t.snapshot().selection(),
        Some(SelectionStatus::Confirmed(first.key()))
    );
    assert_eq!(t.driver.sends.get(), 1);
}

#[test]
fn another_worker_can_win_the_send_grant_without_changing_the_revision_during_a_failed_pin() {
    let t = Trial::new();
    let first = choice(&[file(7)]);
    t.host
        .files(&t.root)
        .select(t.request(2), t.input(first.clone()))
        .expect("pending");
    let pending = t.snapshot();
    let totals = t.db.totals();
    let proposal = Proposal::for_binding(&pending, t.binding).expect("can send");
    let store = &t.host.store;
    let history = t.host.history;
    let (_, base, payloads) = store
        .selection_files(history, t.binding, first.key())
        .expect("group");
    let lease = PayloadLease::acquire(&t.root, base, payloads).expect("winner pins");
    let winner = Cell::new(None);
    let root = Interleaved {
        root: &t.root,
        interrupt: &|point| {
            assert_eq!(point, SyncPoint::BeforePin);
            winner.set(Some(store.begin_selection(history, proposal, &lease)?));
            Err(StoreFailure::Unauthorized)
        },
    };
    let worker = t.host.controls(&t.driver);
    assert_eq!(
        worker.drive_selection(t.binding, &root),
        Err(StoreFailure::StalePlan.into())
    );
    assert_eq!(t.snapshot(), pending);
    assert_eq!(t.db.totals(), totals);
    assert_eq!(
        store
            .control_snapshot(history, t.binding)
            .expect("winner")
            .pending,
        Some(Pending::Dispatching)
    );
    assert_eq!(t.counts(), (1, 1, 1, 1));
    assert_eq!(
        worker.drive_selection(t.binding, &t.root),
        Ok(Progress::Idle)
    );
    assert_eq!(t.driver.sends.get(), 0);
    let action = winner.get().expect("issued");
    let report = t.driver.select(action, &first, lease.into_handle());
    assert_eq!(worker.observe(report), Ok(Progress::Applied));
    assert_eq!(
        t.snapshot().selection(),
        Some(SelectionStatus::Confirmed(first.key()))
    );
    assert_eq!(t.snapshot().revision().get(), pending.revision().get() + 1);
    assert_eq!(t.driver.sends.get(), 1);
}

#[test]
fn changing_intent_during_a_failed_pin_invalidates_even_an_equivalent_proposal() {
    let t = Trial::new();
    let selection = choice(&[file(7)]);
    let receipt = t
        .host
        .files(&t.root)
        .select(t.request(2), t.input(selection.clone()))
        .expect("pending");
    let root = Interleaved {
        root: &t.root,
        interrupt: &|point| {
            assert_eq!(point, SyncPoint::BeforePin);
            let paused = t
                .host
                .service
                .submit(t.client.pause(3, receipt.task, receipt.control_version))
                .expect("pause intent");
            t.host
                .service
                .submit(t.client.resume(4, receipt.task, paused.control_version))
                .expect("resume intent");
            Err(StoreFailure::Unauthorized)
        },
    };
    let worker = t.host.controls(&t.driver);
    assert_eq!(
        worker.drive_selection(t.binding, &root),
        Err(StoreFailure::StalePlan.into())
    );
    let current = t.snapshot();
    assert_eq!(
        current.selection(),
        Some(SelectionStatus::Pending(selection.key()))
    );
    assert_eq!(current.revision().get(), receipt.revision.get() + 2);
    assert_eq!(
        current.control_version().get(),
        receipt.control_version.get() + 2
    );
    assert_eq!(t.counts(), (1, 1, 1, 0));
    assert_eq!(t.driver.sends.get(), 0);
    assert_eq!(
        worker.drive_selection(t.binding, &t.root),
        Ok(Progress::Applied)
    );
    assert_eq!(
        t.snapshot().selection(),
        Some(SelectionStatus::Confirmed(selection.key()))
    );
}
