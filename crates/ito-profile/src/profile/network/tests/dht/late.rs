//! Stop at the first custom cache lookup. Network confirmation, changes
//! of authority, removal and shutdown must still reach their commit points.

use super::*;
use crate::{Desired, StoreFailure};
use std::sync::{Mutex, mpsc};

struct Cache {
    calls: mpsc::Sender<String>,
    first: Mutex<Option<mpsc::Receiver<()>>>,
}

impl Resolver for Cache {
    fn lookup(
        &self,
        host: &str,
        answers: &mut [Ipv4Addr; MAX_DNS_ANSWERS],
    ) -> Result<usize, TrackerError> {
        // Simulate preemption inside a cache hit. No address may reach a
        // socket, even if an obsolete caller tries the second contact.
        let gate = self.first.lock().expect("cache").take();
        self.calls.send(host.into()).expect("observed lookup");
        if let Some(gate) = gate {
            gate.recv_timeout(WAIT)
                .map_err(|_| TrackerError::Cancelled)?;
        }
        answers[0] = Ipv4Addr::LOCALHOST;
        Ok(1)
    }
}

#[test]
fn confirming_an_equal_policy_restarts_the_lookup_without_advancing_its_version() {
    interrupt(Change::Confirm);
}

#[test]
fn a_regrant_starts_its_own_probe_before_using_the_second_name() {
    interrupt(Change::Regrant);
}

#[test]
fn removal_during_a_lookup_releases_files_without_contacting_the_second_name() {
    interrupt(Change::Remove);
}

#[test]
fn shutdown_during_a_lookup_closes_admission_and_discards_the_late_answer() {
    interrupt(Change::Shutdown);
}

enum Change {
    Confirm,
    Regrant,
    Remove,
    Shutdown,
}

fn interrupt(change: Change) {
    let (calls, trace) = mpsc::channel();
    let (release, first) = mpsc::channel();
    let cache = Arc::new(Cache {
        calls,
        first: Mutex::new(Some(first)),
    });
    let (_sessions, _temp, host, app) = profile_with(|options| {
        options
            .resolver(cache)
            .dht_bootstrap(&["first.invalid:6881", "second.invalid:6881"])
            .expect("isolated contacts")
    });
    // The first confirmation must have finished before the first probe.
    let confirm = || {
        host.configure_network(settings(), Default::default())
            .expect("DHT")
    };
    let original = confirm();
    let row = add(&app, 2);
    let task = row.task;
    let next = || trace.recv_timeout(WAIT).expect("lookup");
    assert_eq!(next(), "first.invalid");
    let current = match change {
        Change::Confirm => {
            assert_eq!(confirm(), original);
            Some(app)
        }
        Change::Regrant => {
            let owner = app.scope().principal;
            host.revoke(owner).expect("revoke");
            let replacement = host.client(owner).expect("renew");
            assert_ne!(replacement.scope(), app.scope());
            assert_eq!(app.task_view(task), Err(StoreFailure::Unauthorized.into()));
            Some(replacement)
        }
        Change::Remove => {
            let removed = app.remove(task, Some(row.control_version)).expect("remove");
            let record = app.task_view(task).expect("committed removal").record;
            assert_eq!(record.control_version, removed);
            assert_eq!(record.desired, Desired::Removed);
            assert!(!record.released);
            release.send(()).expect("late answer");
            eventually(|| {
                let view = app.task_view(task).expect("released task");
                assert_eq!(view.record.control_version, removed);
                assert_eq!(view.status.discovery, Discovery::Off);
                view.record.released
            });
            None
        }
        Change::Shutdown => {
            assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::TimedOut));
            assert_eq!(app.task_view(task), Err(ProfileError::Closed));
            release.send(()).expect("late answer");
            None
        }
    };
    if let Some(current) = &current {
        release.send(()).expect("old answer");
        // A surviving probe would continue with the second name. A fresh
        // one starts over and checks both names under the new authority.
        assert_eq!(next(), "first.invalid");
        assert_eq!(next(), "second.invalid");
        eventually(|| {
            let view = current.task_view(task).expect("current owner");
            assert_eq!(view.record.control_version, row.control_version);
            assert_ne!(view.status.discovery, Discovery::Active);
            let Some(review) = view.status.network else {
                return false;
            };
            assert_eq!(
                review.network_version(),
                original.policy().network_version()
            );
            assert_eq!(review.settings(), settings());
            view.status.activity == Activity::Transferring
                && matches!(view.status.discovery, Discovery::Waiting(_))
        });
    }
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    if current.is_none() {
        assert_eq!(trace.try_iter().collect::<Vec<_>>(), Vec::<String>::new());
    }
}
