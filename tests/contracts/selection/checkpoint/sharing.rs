//! The real writer, projection and event stream guard all settings. The
//! probe can lose a reply before or after the physical upload switch moves.

#[path = "sharing/authority.rs"]
mod authority;
#[path = "sharing/capture.rs"]
mod capture;
#[path = "sharing/goals.rs"]
mod goals;
#[path = "sharing/inhibition.rs"]
mod inhibition;
#[path = "sharing/ordering.rs"]
mod ordering;

use super::*;
use ito_domain::{SharingCondition, SharingDecision, SharingGoal, SharingPolicy};
use ito_ports::sharing::{SharingAction, SharingDriver, SharingReply, SharingStore};
use ito_runtime::Checkpoints;
use std::cell::{Cell, RefCell};

use SharingPolicy::{Always, Disabled, DuringDownload, Seed};
use SharingReply::{Active, Pending, Stopped};

#[derive(Default)]
pub(super) struct Probe {
    pub(super) uploaded: Cell<u64>,
    pub(super) active_ms: Cell<u64>,
    pub(super) suspect: Cell<bool>,
    pub(super) verified: Cell<Option<[bool; 3]>>,
    before_send: Cell<Option<fn(&Trial)>>,
    inhibited: Cell<u64>,
    gate: Cell<bool>,
    inhibit_failure: Cell<Option<StoreFailure>>,
    sends: RefCell<Vec<SharingAction>>,
    inspections: Cell<u64>,
    reply: Cell<Option<Result<SharingReply, StoreFailure>>>,
}

impl SharingDriver for Observer<'_> {
    fn inhibit_sharing(
        &self,
        history: ito_ports::store::History,
        binding: Binding,
    ) -> Result<(), StoreFailure> {
        assert_eq!(self.trial.host.history, history);
        assert_eq!(self.trial.binding, binding);
        self.sharing.inhibited.set(self.sharing.inhibited.get() + 1);
        if let Some(error) = self.sharing.inhibit_failure.take() {
            return Err(error);
        }
        self.sharing.gate.set(false);
        Ok(())
    }

    fn share(&self, action: SharingAction) -> Result<SharingReply, StoreFailure> {
        assert_eq!(latest(self.trial), Some(action));
        if let Some(callback) = self.sharing.before_send.take() {
            callback(self.trial);
        }
        let mut sends = self.sharing.sends.borrow_mut();
        if let Some(previous) = sends.last() {
            assert!(action.serial().get() > previous.serial().get());
        }
        sends.push(action);
        self.sharing.gate.set(action.enabled());
        self.sharing
            .reply
            .take()
            .unwrap_or_else(|| Ok(if action.enabled() { Active } else { Stopped }))
    }

    fn inspect_sharing(&self, action: SharingAction) -> Result<SharingReply, StoreFailure> {
        assert_eq!(latest(self.trial), Some(action));
        self.sharing
            .inspections
            .set(self.sharing.inspections.get() + 1);
        self.sharing.reply.take().unwrap_or_else(|| {
            Ok(if self.sharing.gate.get() {
                Active
            } else {
                Stopped
            })
        })
    }
}

fn latest(t: &Trial) -> Option<SharingAction> {
    t.host
        .store
        .sharing_status(t.host.history, &t.snapshot())
        .expect("current setting")
        .latest
}

fn events(t: &Trial) -> Vec<String> {
    t.db.reader()
        .prepare("SELECT kind FROM events WHERE kind LIKE 'sharing_%' ORDER BY seq")
        .expect("query")
        .query_map([], |row| row.get(0))
        .expect("rows")
        .collect::<Result<_, _>>()
        .expect("events")
}

#[test]
fn verified_uploads_stop_at_the_last_required_threshold_and_survive_reopen_without_new_send_rights()
{
    let mut t = installed();
    let goal = SharingGoal::all(&[
        SharingCondition::UploadedBytes(20),
        SharingCondition::ActiveMillis(30),
    ])
    .expect("thresholds");
    let policy = Seed(goal.clone());
    let initial = t.snapshot();
    let saved = {
        let d = Observer::new(&t);
        let h = &t.host;
        let clock = Clock::default();
        let worker = Checkpoints::new(h.store.as_ref(), h.history, &d, &h.scheduler, &clock);
        let b = t.binding;
        assert_eq!(worker.sharing_policy(b), Ok(Disabled));
        let config = worker
            .configure_sharing(b, policy.clone())
            .expect("configured");
        assert_eq!(worker.configure_sharing(b, policy.clone()), Ok(config));
        assert_eq!(latest(&t), None);
        assert!(d.sharing.sends.borrow().is_empty());
        assert_eq!(worker.drive_sharing(b), Ok(Stopped));
        d.sharing.verified.set(Some([true; 3]));
        assert_eq!(worker.drive_sharing(b), Ok(Active));
        let active = t.snapshot();
        clock.set(100);
        d.sharing.uploaded.set(20);
        d.sharing.active_ms.set(29);
        assert_eq!(worker.drive_sharing(b), Ok(Active));
        assert_eq!(active, t.snapshot());
        clock.set(101);
        d.sharing.active_ms.set(30);
        assert_eq!(worker.drive_sharing(b), Ok(Stopped));
        assert_eq!(worker.drive_sharing(b), Ok(Stopped));
        let assessment = worker.sharing(b, &goal).expect("observed");
        assert_eq!(assessment.decision(), SharingDecision::Stop);
        let saved = h
            .store
            .checkpoint(h.history, &t.snapshot())
            .expect("checkpoint")
            .expect("slot");
        assert_eq!(saved.stats(), assessment.stats());
        assert_eq!(saved.stats().uploaded_bytes(), 20);
        assert_eq!(saved.stats().active_ms(), 30);
        assert_eq!(saved.stats().active_counter_ms(), 30);
        assert_eq!(saved.serial().get(), 4);
        assert_eq!(d.sharing.sends.borrow().len(), 3);
        assert_eq!(t.snapshot().revision().get(), initial.revision().get() + 4);
        assert_eq!(t.snapshot().control_version(), initial.control_version());
        assert_eq!(t.counts(), (1, 1, 1, 1));
        assert_eq!(
            events(&t),
            [
                "sharing_configured",
                "sharing_disable",
                "sharing_enable",
                "sharing_disable"
            ]
        );
        assert_eq!(h.scheduler.usage(), Ok(Capacity::default()));
        saved
    };
    let prior = latest(&t);
    let sealed = t.snapshot();
    t.host.close();
    t.host = t.db.reopen();
    assert_eq!(t.snapshot(), sealed);
    assert_eq!(latest(&t), prior);
    assert_eq!(
        t.host.store.checkpoint(t.host.history, &sealed),
        Ok(Some(saved))
    );
    let d = Observer::new(&t);
    assert_eq!(t.host.checkpoints(&d).sharing_policy(t.binding), Ok(policy));
    assert!(d.sharing.sends.borrow().is_empty());
}

#[test]
fn missing_responses_are_inspected_but_proven_mismatches_get_fresh_serials_in_both_directions() {
    let t = installed();
    let d = Observer::new(&t);
    let b = t.binding;
    let worker = t.host.checkpoints(&d);
    let enabled = Always(SharingGoal::CONTINUOUS);
    worker.configure_sharing(b, enabled).expect("policy");
    // Both the original reply and local closure can fail. Only the
    // original error is authoritative, a later readback still sees Active.
    d.sharing
        .inhibit_failure
        .set(Some(StoreFailure::Unavailable));
    d.sharing.reply.set(Some(Err(StoreFailure::OutcomeUnknown)));
    assert_eq!(
        worker.drive_sharing(b),
        Err(WorkerError::Storage(StoreFailure::OutcomeUnknown))
    );
    let first = latest(&t).expect("grant");
    let granted = t.snapshot();
    d.sharing.reply.set(Some(Ok(Pending)));
    assert_eq!(worker.drive_sharing(b), Ok(Pending));
    assert_eq!(worker.drive_sharing(b), Ok(Active));
    assert_eq!(t.snapshot(), granted);
    assert_eq!(d.sharing.sends.borrow().as_slice(), [first]);
    d.sharing.reply.set(Some(Ok(Stopped)));
    assert_eq!(worker.drive_sharing(b), Ok(Active));
    worker.configure_sharing(b, Disabled).expect("manual stop");
    d.sharing.reply.set(Some(Ok(Active)));
    assert_eq!(worker.drive_sharing(b), Err(WorkerError::UnmatchedReply));
    d.sharing.reply.set(Some(Ok(Active)));
    assert_eq!(worker.drive_sharing(b), Ok(Stopped));
    assert_eq!(worker.drive_sharing(b), Ok(Stopped));
    assert_eq!(
        d.sharing
            .sends
            .borrow()
            .iter()
            .map(|a| (a.serial().get(), a.enabled()))
            .collect::<Vec<_>>(),
        [(2, true), (3, true), (5, false), (6, false)]
    );
    assert_eq!(d.sharing.inspections.get(), 5);
    assert_eq!(t.counts(), (1, 1, 1, 1));
    assert_eq!(
        events(&t),
        [
            "sharing_configured",
            "sharing_enable",
            "sharing_enable",
            "sharing_configured",
            "sharing_disable",
            "sharing_disable"
        ]
    );
}

#[test]
fn suspect_pieces_revoke_the_same_selection_and_progress_cannot_reopen_a_completed_download() {
    let t = installed();
    let d = Observer::new(&t);
    let b = t.binding;
    let worker = t.host.checkpoints(&d);
    worker
        .configure_sharing(b, DuringDownload(SharingGoal::CONTINUOUS))
        .expect("policy");
    d.sharing.verified.set(Some([false, false, true]));
    assert_eq!(worker.drive_sharing(b), Ok(Active));
    d.sharing.suspect.set(true);
    assert_eq!(worker.drive_sharing(b), Ok(Stopped));
    let blocked = latest(&t).expect("blocked");
    assert!(blocked.needs_recheck());
    assert!(!blocked.enabled());
    assert_eq!(blocked.selection(), choice(&[file(7)]).key());
    assert_eq!(worker.drive_sharing(b), Ok(Stopped));
    d.sharing.suspect.set(false);
    assert_eq!(worker.drive_sharing(b), Ok(Active));
    d.sharing.verified.set(None);
    assert_eq!(worker.drive_sharing(b), Ok(Stopped));
    d.sharing.verified.set(Some([true; 3]));
    assert_eq!(worker.drive_sharing(b), Ok(Stopped));
    assert_eq!(d.sharing.sends.borrow().len(), 4);
    assert_eq!(
        events(&t),
        [
            "sharing_configured",
            "sharing_enable",
            "sharing_disable",
            "sharing_enable",
            "sharing_disable"
        ]
    );
    assert_eq!(t.counts(), (1, 1, 1, 1));
}
