//! A lost readback survives until independent exit evidence and exclusive
//! custody cover the same execution. Recheck the latest requested files.

use super::*;
use ito_domain::{Completion, Download};
use ito_ports::{
    checkpoint::SessionRegistration,
    recovery::{ProfileInventory, RecoverySurvey},
    store::History,
};

impl SessionRegistration for Observer<'_> {
    fn registered_for(
        &self,
        history: History,
        download: Download,
        manifest: Option<ManifestId>,
    ) -> bool {
        let task = self.trial.snapshot();
        history == self.trial.host.history
            && download == task.download()
            && manifest == task.latest_selection().map(|key| key.manifest_id)
    }
}

struct Survey(Option<Session>);

impl RecoverySurvey for Survey {
    fn survey(&self, _: History) -> Option<ProfileInventory> {
        None
    }

    fn after_exit(&self, history: History, session: Session) -> Option<ProfileInventory> {
        (self.0 == Some(session)).then(|| ProfileInventory {
            history,
            sessions: vec![session],
            writers: Vec::new(),
        })
    }
}

#[test]
fn exit_after_dispatch_before_priority_readback_preserves_the_seal_without_a_read_grant() {
    let t = installed();
    let h = &t.host;
    let clock = Clock::default();
    let sessions = Sessions::new(&t, None);
    let mut live = Retirements::new(h.store.as_ref(), h.history, &sessions, &h.scheduler, &clock);
    let task = t.snapshot().execution().task;
    let next = live.retire(task, successor(&t), &t.root).expect("retire");
    let sealed = t.snapshot();
    assert_eq!(sealed.completion(), Some(Completion::WantedOnly));
    let driver = Driver::with_writer(next.session, BindingId::new(42).expect("replacement"));
    let grant = h
        .delivery(&driver)
        .dispatch_files(task, &t.root)
        .expect("dispatch");
    assert_eq!(grant.execution, next);
    pause(&t);
    let pending = t.snapshot();
    assert!(matches!(pending.creation(), Creation::Bound(..)));
    assert_eq!(
        pending.selection(),
        Some(SelectionStatus::Pending(choice(&[file(7)]).key()))
    );
    assert_eq!(pending.completion(), sealed.completion());
    assert_eq!(pending.desired(), Desired::Paused);
    assert_eq!(driver.probe(file(7)), Err(StoreFailure::Unauthorized));
    let totals = t.db.totals();
    driver.retire();
    let fresh = next_session(next.session);
    let observer = Observer::for_session(&t, fresh);
    let worker = Retirements::new(h.store.as_ref(), h.history, &observer, &h.scheduler, &clock);
    let new = worker
        .retire_after_exit(task, fresh, &t.root, &Survey(Some(next.session)))
        .expect("independent exit");
    check_handoff(&t, &pending, totals, new);
    let retired = t.snapshot();
    assert_eq!(retired.completion(), sealed.completion());
    assert_eq!(retired.selection(), pending.selection());
    assert_eq!(retired.confirmed_selection(), None);
    assert!(retired.rechecking());
    assert_eq!(observer.calls(), 0);
    h.store.close().expect("close");
    let reopened = t.db.reopen();
    assert_eq!(reopened.snapshot(t.client.scope, task), retired);
    reopened.close();
}

#[test]
fn an_unanswered_change_requires_independent_exit_and_keeps_the_latest_choice_pending() {
    let t = installed();
    let h = &t.host;
    pause(&t);
    let controls = h.controls(&t.driver);
    assert_eq!(controls.drive(t.binding), Ok(Progress::Applied));
    let first = choice(&[file(7)]);
    let edit = first
        .replace(
            first.manifest_id(),
            first.selection_version(),
            &[file(u64::MAX)],
        )
        .expect("change files");
    let accepted = h
        .files(&t.root)
        .select(t.request(4), t.input(edit.clone()))
        .expect("desired files");
    let task = accepted.task;
    h.service
        .submit(t.client.resume(5, task, accepted.control_version))
        .expect("run");
    t.driver.lose_reply.set(true);
    assert_eq!(
        controls.drive_selection(t.binding, &t.root),
        Ok(Progress::Uncertain)
    );
    let late = t.driver.report();
    let pending = t.snapshot();
    let totals = t.db.totals();
    assert_eq!(pending.checkpoint_serial(), None);
    assert_eq!(pending.latest_selection(), Some(edit.key()));
    let clock = Clock::default();
    let sessions = Sessions::new(&t, None);
    let mut live = Retirements::new(h.store.as_ref(), h.history, &sessions, &h.scheduler, &clock);
    let busy = Err(StoreFailure::Busy.into());
    assert_eq!(live.retire(task, successor(&t), &t.root), busy);
    assert!(sessions.calls.borrow().is_empty());
    let observer = Observer::for_session(&t, successor(&t));
    let worker = Retirements::new(h.store.as_ref(), h.history, &observer, &h.scheduler, &clock);
    let retire = |survey: &Survey| worker.retire_after_exit(task, successor(&t), &t.root, survey);
    let survey = Survey(Some(h.session));
    assert_eq!(retire(&survey), busy);
    t.driver.retire();
    assert_eq!(
        retire(&Survey(None)),
        Err(StoreFailure::Unauthorized.into())
    );
    assert_eq!(t.snapshot(), pending);
    assert_eq!(t.db.totals(), totals);
    let next = retire(&survey).expect("exclusive custody and independent evidence");
    check_handoff(&t, &pending, totals, next);
    let recovered = t.snapshot();
    assert_eq!(
        recovered.selection(),
        Some(SelectionStatus::Pending(first.key()))
    );
    assert!(recovered.needs_full_recheck());
    assert_eq!(observer.calls(), 0);
    assert_eq!(controls.observe(late), Ok(Progress::Idle));
    assert_eq!(t.snapshot(), recovered);
    h.store.close().expect("reopen");
    let reopened = t.db.reopen();
    assert_eq!(reopened.snapshot(t.client.scope, task), recovered);
    let driver = Driver::with_writer(next.session, BindingId::new(42).expect("replacement"));
    let grant = reopened
        .delivery(&driver)
        .dispatch_files(task, &t.root)
        .expect("new grant");
    let fresh = Binding {
        attempt: grant,
        id: BindingId::new(42).expect("replacement"),
    };
    let controls = reopened.controls(&driver);
    assert_eq!(controls.drive(fresh), Ok(Progress::Applied));
    assert_eq!(
        controls.drive_selection(fresh, &t.root),
        Ok(Progress::Applied)
    );
    assert_eq!(driver.probe(file(u64::MAX)), Ok(()));
    assert_eq!(driver.probe(file(7)), Err(StoreFailure::Unauthorized));
    let confirmed = reopened.snapshot(t.client.scope, task);
    assert!(confirmed.rechecking());
    assert!(confirmed.writers().all_paused());
    assert_eq!(confirmed.checkpoint_serial(), None);
    driver.retire();
    reopened.close();
}
