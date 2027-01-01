//! Backup activation revokes even settled observations. Retiring a writer
//! resolves its own obligation without changing the identity of any peer.

use super::*;
use crate::{OpenMode, Result};
use ito_ports::{
    acceptance::Remove,
    control::{Child, ControlStore, Outcome, Progress, Proposal, Report},
    store::{StoreEpoch, StoreFailure},
};

#[test]
fn backup_activation_drops_every_send_right_and_begins_a_fresh_counter() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("restored.db");
    let store = open(&dir.path().join("primary.db"));
    let binding = bind(&store, 1);
    let other = bind(&store, 2);
    let second = send(&store, other, SourcePrivacy::Private);
    store
        .commit_session(&confirm(&store, &second))
        .expect("first physical reply");
    let first = send(&store, binding, SourcePrivacy::Public);
    let confirmation = confirm(&store, &first);
    store.commit_session(&confirmation).expect("published");
    activate(&store, &first);
    let pending = issue(&store, binding, SourcePrivacy::Private);
    store.backup(&path)?;
    store.close()?;
    let history = original();
    let restored = SqliteStore::open(
        &path,
        OpenMode::Restore {
            profile: history.profile,
            previous: history.epoch,
            epoch: StoreEpoch::new(12).expect("new history"),
        },
        FixedClock,
    )?;
    let fresh = restored.history;
    assert_eq!(
        restored.commit_session(&pending),
        Err(StoreFailure::WrongEpoch)
    );
    assert_eq!(
        restored.commit_session(&confirmation),
        Err(StoreFailure::WrongEpoch)
    );
    assert_eq!(
        restored.network_origin(history, binding),
        Err(StoreFailure::WrongEpoch)
    );
    assert_eq!(
        restored.network_status(history, binding),
        Err(StoreFailure::WrongEpoch)
    );
    assert_eq!(
        restored.session_snapshot(history, binding),
        Err(StoreFailure::WrongEpoch)
    );
    assert_eq!(restored.network_origin(fresh, binding), Ok(None));
    let snapshot = restored
        .session_snapshot(fresh, binding)
        .expect("inherited");
    assert!(snapshot.facts.recovery_required);
    assert!(snapshot.facts.task.is_frozen());
    assert_eq!(snapshot.policy, NetworkPolicy::initial());
    assert_eq!(
        snapshot.status,
        NetworkStatus {
            latest: None,
            published: None,
            last_issued: None,
            settled: false,
            other_bindings: OtherBindings::Waiting,
        }
    );
    // Only a new, fully closed assignment is admissible during recovery.
    let new = send(&restored, binding, SourcePrivacy::Private);
    assert_eq!(new.sequence.get(), 1);
    assert_eq!(
        new.stage,
        ito_ports::network::NetworkStage::Prepare(NetworkSettings::CLOSED)
    );
    assert_eq!(new.effective().settings(), NetworkSettings::CLOSED);
    assert_eq!(new.history, fresh);
    assert_ne!(new, first);
    restored
        .commit_session(&confirm(&restored, &new))
        .expect("first closed");
    assert_eq!(status(&restored, binding).published, None);
    assert!(!status(&restored, binding).settled);
    assert_eq!(restored.network_origin(fresh, other), Ok(None));
    restored.close()?;
    let reopened = SqliteStore::open(&path, existing(fresh), FixedClock)?;
    assert_eq!(
        reopened.network_origin(fresh, binding),
        Ok(Some(new.clone()))
    );
    reopened
        .commit_session(&confirm(&reopened, &new))
        .expect("reinspect");
    assert!(!status(&reopened, binding).settled);
    let closed = send(&reopened, other, SourcePrivacy::Private);
    reopened
        .commit_session(&confirm(&reopened, &closed))
        .expect("both closed");
    assert!(status(&reopened, binding).settled);
    assert_eq!(status(&reopened, binding).published, Some(closed.sequence));
    Ok(())
}

fn remove(store: &SqliteStore, binding: Binding) -> Result<Proposal> {
    let task = facts(store, binding).task;
    let scope = store.authorize(PrincipalId::new(binding.id.get()).expect("owner"))?;
    let remove = Remove {
        task: binding.attempt.execution.task,
        request: RequestId::new(2).expect("request"),
        expected: task.control_version(),
    };
    let request = Request {
        scope,
        window: store.issue_window(scope, NonZeroU32::new(10).expect("ttl"))?,
        command: Command::Remove(remove),
    };
    let plan = CommitPlan::remove(&task, remove).expect("plan removal");
    let proposal = Proposal::for_binding(plan.next(), binding).expect("stop");
    store.commit(request, plan).expect("remove");
    Ok(proposal)
}

#[test]
fn only_the_last_proven_stop_can_release_a_stale_network_obligation() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let store = open(&path);
    let a = bind(&store, 1);
    let b = bind(&store, 2);
    let current = send(&store, b, SourcePrivacy::Public);
    let waiting = send(&store, a, SourcePrivacy::Private);
    let retired = waiting.sequence;
    store
        .commit_session(&confirm(&store, &current))
        .expect("B confirmed");
    let delayed = confirm(&store, &waiting);
    let proposal = remove(&store, a)?;
    assert_eq!(store.commit_session(&delayed), Err(StoreFailure::StalePlan));
    let action = store
        .begin_control(original(), proposal)
        .expect("send stop");
    assert!(!status(&store, b).settled);
    assert_eq!(status(&store, b).published, None);
    let reply = Report {
        action,
        outcome: Outcome::stopping(vec![Child {
            lifetime: BindingId::new(91).expect("child"),
            native: std::num::NonZeroU64::MIN,
            stopped: true,
            closed: true,
            detached: true,
        }]),
    };
    assert_eq!(
        store.finish_control(original(), action, reply),
        Ok(Progress::Drained)
    );
    assert_eq!(
        store.session_snapshot(original(), a),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(store.network_origin(original(), a), Ok(Some(waiting)));
    let active = status(&store, b);
    assert!(active.settled);
    assert_eq!(active.published, Some(retired));
    store.close()?;
    let reopened = SqliteStore::open(&path, existing(original()), FixedClock)?;
    assert!(!status(&reopened, b).settled);
    assert_eq!(
        status(&reopened, b).other_bindings,
        OtherBindings::Confirmed
    );
    reopened
        .commit_session(&confirm(&reopened, &current))
        .expect("reinspect B");
    assert_eq!(status(&reopened, b), active);
    let next = send(&reopened, b, SourcePrivacy::Private);
    assert_eq!(next.sequence.get(), retired.get() + 1);
    reopened.close()?;
    let db = crate::open::writer(&path, existing(original()))?;
    mark_prior_sends(&db)?;
    drop(db);
    let upgraded = SqliteStore::open(&path, existing(original()), FixedClock)?;
    assert_eq!(
        upgraded.session_snapshot(original(), a),
        Err(StoreFailure::StalePlan)
    );
    let old = upgraded
        .network_origin(original(), a)
        .expect("retired")
        .expect("origin");
    assert_eq!(old.sequence, retired);
    assert_eq!(
        old.stage,
        ito_ports::network::NetworkStage::HistoricalPreparation(NetworkSettings::CLOSED)
    );
    assert!(!observed(&old).matches(&old));
    assert_eq!(
        status(&upgraded, b).other_bindings,
        OtherBindings::Confirmed
    );
    upgraded.close()
}

#[test]
fn a_matching_numeric_binding_cannot_retarget_a_session_or_expose_its_origin() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let store = open(&dir.path().join("profile.db"));
    let binding = bind(&store, 1);
    let first = send(&store, binding, SourcePrivacy::Public);
    let mut other = binding;
    other.attempt.execution.session.epoch = InstanceEpoch::new(5).expect("unrelated");
    assert_eq!(
        store.network_origin(original(), other),
        Err(StoreFailure::UnmatchedBinding)
    );
    assert_eq!(
        store.network_status(original(), other),
        Err(StoreFailure::UnmatchedBinding)
    );
    assert_eq!(
        store.session_snapshot(original(), other),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(store.network_origin(original(), binding), Ok(Some(first)));
    Ok(())
}
