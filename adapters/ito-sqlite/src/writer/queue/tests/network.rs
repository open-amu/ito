//! Policy withdrawals may overtake older queued grants. These tests hold
//! the real writer and observe both lanes without exposing test-only APIs.

use super::Queue;
use crate::{OpenMode, Result, SqliteStore};
use ito_domain::{
    NetworkCapabilities, NetworkCapability, NetworkConditions, NetworkLimits, NetworkPolicy,
    NetworkSettings,
};
use ito_ports::{
    clock::Clock,
    network::{NetworkPlan, NetworkStore},
    store::{History, ProfileId, StoreEpoch, StoreFailure},
};
use std::{sync::mpsc, thread, time::Duration};

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> u64 {
        1
    }
}

fn create() -> OpenMode {
    OpenMode::Create {
        profile: ProfileId::new(1).expect("profile"),
        epoch: StoreEpoch::new(2).expect("store epoch"),
    }
}

fn tcp(connections: u32) -> NetworkSettings {
    let caps = NetworkCapabilities::from([NetworkCapability::OutboundTcp]);
    let limits = NetworkLimits::new(Some(connections), Some(10), Some(10)).expect("limits");
    NetworkSettings::new(caps, limits).expect("request")
}

fn change(
    history: History,
    current: &NetworkPolicy,
    settings: NetworkSettings,
    conditions: NetworkConditions,
) -> NetworkPlan {
    NetworkPlan::configure(history, current, settings, conditions)
        .expect("valid edit")
        .expect("changed")
}

fn enable(store: &SqliteStore) -> NetworkPolicy {
    let plan = change(
        store.history,
        &NetworkPolicy::initial(),
        tcp(1),
        NetworkConditions::default(),
    );
    assert_eq!(store.commit_network(&plan), Ok(()));
    plan.next().clone()
}

// Dropping the sender resumes the consumer even if an assertion fails.
fn hold(queue: &Queue) -> Result<mpsc::Sender<()>> {
    let (started, wait) = mpsc::channel();
    let (resume, blocked) = mpsc::channel();
    queue.push(
        false,
        Box::new(move |_| {
            started.send(()).expect("consumer running");
            let _ = blocked.recv_timeout(Duration::from_secs(30));
        }),
    )?;
    wait.recv().expect("writer held");
    Ok(resume)
}

fn queued(queue: &Queue, ordinary: usize, urgent: usize) -> Result<()> {
    let (pending, _) = queue
        .changed
        .wait_timeout_while(queue.pending()?, Duration::from_secs(5), |p| {
            (p.ordinary.len(), p.urgent.len()) != (ordinary, urgent)
        })
        .expect("consumer held");
    let actual = (pending.ordinary.len(), pending.urgent.len());
    drop(pending);
    assert_eq!(actual, (ordinary, urgent));
    Ok(())
}

#[test]
fn a_withdrawal_overtakes_an_ordinary_backlog_and_invalidates_the_queued_grant() -> Result<()> {
    for (settings, conditions) in [
        (NetworkSettings::CLOSED, NetworkConditions::default()),
        (
            tcp(1),
            NetworkConditions {
                paused: true,
                ..Default::default()
            },
        ),
        (
            tcp(1),
            NetworkConditions {
                low_battery: true,
                ..Default::default()
            },
        ),
        (
            tcp(1),
            NetworkConditions {
                metered: true,
                ..Default::default()
            },
        ),
        (
            tcp(1),
            NetworkConditions {
                switching: true,
                ..Default::default()
            },
        ),
    ] {
        let dir = crate::fixture::tempdir()?;
        let store = SqliteStore::open(&dir.path().join("profile.db"), create(), FixedClock)?;
        let queue = &store.writer.queue;
        let current = enable(&store);
        let widen = change(
            store.history,
            &current,
            tcp(2),
            NetworkConditions::default(),
        );
        let restrict = change(store.history, &current, settings, conditions);
        thread::scope(|threads| -> Result<()> {
            let resume = hold(queue)?;
            let ordinary = threads.spawn(|| store.commit_network(&widen));
            queued(queue, 1, 0)?;
            for _ in 1..56 {
                queue.push(false, Box::new(|_| {}))?;
            }
            assert_eq!(store.commit_network(&widen), Err(StoreFailure::Busy));
            let urgent = threads.spawn(|| store.commit_network(&restrict));
            queued(queue, 56, 1)?;
            drop(resume);
            assert_eq!(urgent.join().expect("withdrawal"), Ok(()));
            assert_eq!(
                ordinary.join().expect("grant"),
                Err(StoreFailure::StalePlan)
            );
            Ok(())
        })?;
        assert_eq!(
            store.network_policy(store.history),
            Ok(restrict.next().clone())
        );
    }
    Ok(())
}

#[test]
fn exhausting_both_lanes_leaves_a_withdrawal_uncommitted_and_retryable() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, create(), FixedClock)?;
    let history = store.history;
    let current = enable(&store);
    let queue = &store.writer.queue;
    let resume = hold(queue)?;
    for index in 0..64 {
        queue.push(index >= 56, Box::new(|_| {}))?;
    }
    let close = change(
        history,
        &current,
        NetworkSettings::CLOSED,
        NetworkConditions::default(),
    );
    let pause = change(
        history,
        &current,
        tcp(1),
        NetworkConditions {
            paused: true,
            ..Default::default()
        },
    );
    for plan in [&close, &pause] {
        assert_eq!(store.commit_network(plan), Err(StoreFailure::Busy));
    }
    drop(resume);
    store.close()?;
    let mode = OpenMode::Existing {
        profile: history.profile,
        epoch: history.epoch,
    };
    let reopened = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(reopened.network_policy(history), Ok(current));
    assert_eq!(reopened.commit_network(&close), Ok(()));
    assert_eq!(reopened.network_policy(history), Ok(close.next().clone()));
    Ok(())
}
