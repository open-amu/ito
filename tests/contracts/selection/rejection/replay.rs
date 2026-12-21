//! Replaying a refusal cannot authorize the same priorities under a newer
//! key. Historical projections keep the accepted and effective choices apart.

use super::*;

#[test]
fn a_definitive_refusal_preserves_the_prior_group_but_consumes_the_requested_version() {
    for changed in [false, true] {
        let mut t = Trial::new();
        let first = choice(&[file(7)]);
        let selection = if changed {
            confirm(&t, 2, first.clone());
            replace(&first, &[file(u64::MAX)])
        } else {
            first.clone()
        };
        let fallback = t.snapshot().selection();
        let request = t.request(3);
        let input = t.input(selection.clone());
        let receipt = t
            .host
            .files(&t.root)
            .select(request, input.clone())
            .expect("pending");
        let pending = t.snapshot();
        let totals = t.db.totals();
        let attempted = selection.selection_version().get();
        t.driver.response.replace(Some(Outcome::NotApplied));
        assert_eq!(
            t.host
                .controls(&t.driver)
                .drive_selection(t.binding, &t.root),
            Ok(Progress::NotApplied)
        );
        let rejected = assert_rejected(&t, &pending, fallback);
        assert_eq!(
            t.db.totals(),
            ito_contracts::Totals {
                events: totals.events + 1,
                ..totals
            }
        );
        assert_eq!(t.counts(), (attempted, attempted, attempted, attempted));
        assert_eq!(t.driver.sends.get() as u64, attempted);
        assert_eq!(
            t.driver.probe(selection.files()[0]),
            Err(StoreFailure::Unauthorized)
        );
        if changed {
            assert_eq!(t.driver.custody(), PayloadCustody::Retained);
            assert_eq!(t.driver.probe(file(7)), Ok(()));
        } else {
            assert_eq!(t.driver.custody(), PayloadCustody::Detached);
        }
        let refusal = t.driver.report();
        assert_eq!(refusal.outcome, Outcome::NotApplied);
        assert_idle(&t);
        t.host.close();
        t.host = t.db.reopen();
        assert_eq!(t.snapshot(), rejected);
        assert_idle(&t);
        let before_replay = t.db.totals();
        assert_eq!(
            t.host.files(&t.root).select(request, input.clone()),
            Ok(receipt)
        );
        let worker = t.host.controls(&t.driver);
        assert_eq!(worker.observe(refusal.clone()), Ok(Progress::NotApplied));
        assert_eq!(t.snapshot(), rejected);
        assert_eq!(t.db.totals(), before_replay);

        // An explicit retry may request exactly the same files, but even
        // identical priorities can only be confirmed by the new action.
        let next = Selection::after_rejection(
            selection.manifest(),
            rejected.latest_selection().expect("last accepted"),
            selection.files(),
        )
        .expect("explicit retry");
        assert_eq!(next.selection_version().get(), attempted + 1);
        let accepted = t
            .host
            .files(&t.root)
            .select(t.request(4), t.input(next.clone()))
            .expect("new version");
        let retry = t.snapshot();
        assert_eq!(
            retry.selection(),
            Some(SelectionStatus::Pending(next.key()))
        );
        assert_eq!(
            retry.control_version().get(),
            rejected.control_version().get() + 1
        );
        let late = Report {
            action: refusal.action,
            outcome: Outcome::Selected {
                enabled: next.priorities(next.manifest()).expect("same slots"),
            },
        };
        assert_eq!(
            worker.observe(late),
            Err(StoreFailure::UnmatchedReply.into())
        );
        assert_eq!(worker.observe(refusal.clone()), Ok(Progress::NotApplied));
        assert_eq!(t.snapshot(), retry);
        assert_eq!(
            worker.drive_selection(t.binding, &t.root),
            Ok(Progress::Applied)
        );
        assert_ne!(t.driver.report().action.id, refusal.action.id);
        let confirmed = t.snapshot();
        assert_eq!(
            confirmed.selection(),
            Some(SelectionStatus::Confirmed(next.key()))
        );
        assert_eq!(confirmed.revision().get(), accepted.revision.get() + 1);
        assert_eq!(confirmed.control_version(), accepted.control_version);
        assert_eq!(t.driver.probe(selection.files()[0]), Ok(()));
        assert_eq!(worker.observe(refusal), Ok(Progress::NotApplied));
        assert_eq!(t.host.files(&t.root).select(request, input), Ok(receipt));
        assert_eq!(t.snapshot(), confirmed);
        assert_eq!(
            t.counts(),
            (attempted + 1, attempted, attempted, attempted + 1)
        );
        t.host.close();
        t.host = t.db.reopen();
        assert_eq!(t.snapshot(), confirmed);
    }
}

#[test]
fn successive_refusals_preserve_the_layout_and_replay_without_borrowing_a_later_confirmation() {
    let mut t = Trial::new();
    let filter = Filter::Task(t.binding.attempt.execution.task);
    let scope = t.client.scope;
    let start = t
        .host
        .store
        .snapshot(scope, filter)
        .expect("baseline")
        .high_water;
    let first = choice(&[file(7)]);
    let second = replace(&first, &[file(u64::MAX)]);
    for (request, selection) in [(2, &first), (3, &second)] {
        t.host
            .files(&t.root)
            .select(t.request(request), t.input(selection.clone()))
            .expect("selection");
        let pending = t.snapshot();
        t.driver.response.replace(Some(Outcome::NotApplied));
        assert_eq!(
            t.host
                .controls(&t.driver)
                .drive_selection(t.binding, &t.root),
            Ok(Progress::NotApplied)
        );
        assert_rejected(&t, &pending, None);
    }
    let before = t.snapshot();
    let totals = t.db.totals();
    let request = t.request(4);
    let altered = FileManifest::new(second.manifest_id(), 8, &second.manifest().entries())
        .expect("new piece width");
    let wrong =
        Selection::after_rejection(&altered, second.key(), first.files()).expect("altered layout");
    let files = t.host.files(&t.root);
    assert_eq!(
        files.select(request, t.input(wrong)),
        Err(StoreFailure::StalePlan.into())
    );
    for stale in [&first, &second] {
        assert_eq!(
            files.select(request, t.input(stale.clone())),
            Err(PlanError::Domain(DomainError::SelectionConflict).into())
        );
    }
    assert_eq!(t.snapshot(), before);
    assert_eq!(t.db.totals(), totals);
    assert_eq!(t.counts(), (2, 2, 2, 2));
    let third = replace(&second, first.files());
    let confirmed = confirm(&t, 4, third.clone());
    t.host.close();
    t.host = t.db.reopen();
    assert_eq!(t.snapshot(), confirmed);
    let replay = t
        .host
        .store
        .scan(scope, filter, start, NonZeroU16::MAX)
        .expect("historical changes");
    let outcomes = replay
        .changes
        .iter()
        .map(|row| (row.latest_selection, row.selection))
        .collect::<Vec<_>>();
    assert_eq!(
        outcomes,
        [
            (
                Some(first.key()),
                Some(SelectionStatus::Pending(first.key()))
            ),
            (Some(first.key()), None),
            (
                Some(second.key()),
                Some(SelectionStatus::Pending(second.key()))
            ),
            (Some(second.key()), None),
            (
                Some(third.key()),
                Some(SelectionStatus::Pending(third.key()))
            ),
            (
                Some(third.key()),
                Some(SelectionStatus::Confirmed(third.key()))
            ),
        ]
    );
    assert_eq!(t.counts(), (3, 2, 2, 3));
}
