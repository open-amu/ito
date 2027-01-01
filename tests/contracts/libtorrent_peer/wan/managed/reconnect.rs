//! A replacement grant may reuse a public endpoint. The station minimum
//! still binds every writer, including one that has lost its only peer.

#[path = "limits.rs"]
mod limits;
#[path = "local_edits.rs"]
mod local_edits;

use super::{super::tls::Dns, *};
use ito_contracts::managed::active_execution;
use ito_domain::NetworkCapability::HttpsTracker;
use ito_profile::{Desired, NetworkConditions};
use std::{io::ErrorKind, net::TcpListener};

fn together<T: Send>(cases: [T; 4], run: impl Fn(T) + Sync) {
    std::thread::scope(|scope| {
        for case in cases {
            let run = &run;
            scope.spawn(move || run(case));
        }
    });
}

// Every public scenario owns one native slot and a private profile.
// Bind all station, initial and replacement sockets before allowing a
// withdrawal. A sibling must never reuse a released candidate's address.
fn public(cases: [(Change, Candidate); 4]) {
    let batch = cases.map(|case| (case, Tracker::new(), Peer::reconnectable(false)));
    together(batch, |((change, candidate), tracker, peer)| {
        let _slot = slots::Slot::acquire();
        reconnect(change, candidate, tracker, peer);
    });
}

#[test]
fn a_public_batch_starts_all_four_cases_before_any_needs_to_finish() {
    use std::sync::mpsc;
    let (started, arrivals) = mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            together([0, 1, 2, 3], |index| {
                let (allow, gate) = mpsc::channel();
                started.send((index, allow)).expect("announce");
                gate.recv_timeout(WAIT).expect("all four have started");
            });
        });
        let mut batch = std::array::from_fn::<_, 4, _>(|_| {
            arrivals.recv_timeout(WAIT).expect("four independent cases")
        });
        batch.sort_by_key(|(index, _)| *index);
        for (expected, (index, allow)) in batch.into_iter().enumerate() {
            assert_eq!(index, expected);
            allow.send(()).expect("finish");
        }
    });
}

#[test]
fn isolated_wan_a_managed_writer_reconnects_before_the_regular_tracker_interval() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    use Change::{Limits, Pause, Rates, Switch};
    public([Pause, Switch, Limits, Rates].map(|change| (change, Candidate::Available)));
    let replacement = || Candidate::Replace(TcpListener::bind((peer::NEAR, 0)).expect("new peer"));
    public([
        (Pause, replacement()),
        (Switch, replacement()),
        (Limits, replacement()),
        (Switch, Candidate::Gone),
    ]);
    eprintln!("ITO_LINK managed_reconnect=passed");
}

pub(in crate::wan) fn private(port: u16) {
    let _slot = slots::Slot::acquire();
    for change in [Change::Pause, Change::Switch, Change::Limits] {
        reconnect(
            change,
            Candidate::Private(port),
            Tracker::new(),
            Peer::reconnectable(true),
        );
    }
}

enum Candidate {
    Available,
    Gone,
    Replace(TcpListener),
    Private(u16),
}

#[derive(Clone, Copy)]
enum Change {
    Pause,
    Switch,
    Limits,
    Rates,
}

fn quiet(listener: &TcpListener) {
    listener
        .set_nonblocking(true)
        .expect("observe pending connections");
    assert!(matches!(listener.accept(), Err(error) if error.kind() == ErrorKind::WouldBlock));
}

fn reconnect(
    change: Change,
    candidate: Candidate,
    tracker: Tracker,
    (partial, listener): (Peer, TcpListener),
) {
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let host = ManagedProfile::create(options(&db, &root).resolver(Arc::new(Dns::default())))
        .expect("profile");
    let app = client(&host);
    let (selected, policy) = if let Candidate::Private(port) = candidate {
        let endpoint = format!(
            "https://tracker.invalid:{port}/announce?passkey=synthetic%2Fsealed&fixture={}",
            partial.port()
        );
        let policy = NetworkSettings::new(
            [OutboundTcp, HttpsTracker].into(),
            NetworkLimits::new(Some(16), Some(2_000_000), Some(1_000_000)).expect("rates"),
        )
        .expect("private HTTPS");
        (select_from(&app, &peer::private(), &endpoint), policy)
    } else {
        (select(&app, &tracker), network())
    };
    ready(&app, selected);
    let task = selected.task;
    let before = app.task_view(task).expect("initial choice").record;
    let execution = active_execution(&db.path().join("tasks.db"), task);
    host.configure_network(policy, Default::default())
        .expect("first route");
    let announced = match candidate {
        Candidate::Private(_) => None,
        Candidate::Replace(_) => Some(tracker.start_long(&partial, 2)),
        Candidate::Available | Candidate::Gone => Some(tracker.start_long(&partial, 1800)),
    };
    let reader = app.open_reader(task, file(), WAIT).expect("prefix");
    let mut bytes = vec![0; peer::payload().len()];
    assert_eq!(
        reader.read_at(0, &mut bytes[..PARTIAL], WAIT),
        Ok(ReadStatus::Ready)
    );
    reader.cancel();
    let original = partial.peer_id().expect("first handshake");
    if let Some(announced) = announced {
        assert_eq!(original, announced);
    }
    poll("active route and discovery", || {
        let status = app.task_view(task).expect("connected").status;
        (status.activity == Activity::Transferring && status.discovery == Discovery::Active)
            .then_some(())
    });
    assert!(!partial.disconnected());
    let peers = app.connected_peers(task).expect("active endpoint");
    assert_eq!(peers.len(), 1);
    assert!(peers[0].address.is_ipv4() && peers[0].address.port() == partial.port());
    assert_eq!(peers[0].progress_ppm, 250_000);
    quiet(&listener);
    let reachable = matches!(candidate, Candidate::Available | Candidate::Private(_));
    let retained = reachable.then_some(listener);
    let withdrawn = || {
        poll("withdrawn", || partial.disconnected().then_some(()));
        assert!(
            app.connected_peers(task)
                .expect("retired endpoint")
                .is_empty()
        );
        tracker.quiet();
        if let Some(queue) = &retained {
            quiet(queue);
        }
    };
    let current = match change {
        Change::Pause => {
            let paused = app
                .pause(task, Some(selected.control_version))
                .expect("pause");
            poll("confirmed pause", || {
                let view = app.task_view(task).expect("pause");
                (view.record.desired == Desired::Paused && view.status.activity == Activity::Idle)
                    .then_some(())
            });
            withdrawn();
            app.resume(task, Some(paused)).expect("resume")
        }
        Change::Switch => {
            host.configure_network(
                policy,
                NetworkConditions {
                    switching: true,
                    ..Default::default()
                },
            )
            .expect("switch");
            withdrawn();
            host.configure_network(policy, Default::default())
                .expect("return");
            selected.control_version
        }
        Change::Limits | Change::Rates => {
            let limits = if matches!(change, Change::Rates) {
                NetworkLimits::new(Some(16), Some(1_000_000), Some(500_000))
            } else {
                NetworkLimits::new(Some(8), Some(2_000_000), Some(1_000_000))
            }
            .expect("lower limit");
            let settings = NetworkSettings::new(policy.capabilities(), limits).expect("limits");
            host.configure_network(settings, Default::default())
                .expect("change");
            selected.control_version
        }
    };
    poll("old peer detached", || partial.disconnected().then_some(()));
    assert_eq!(partial.finish(), PARTIAL);
    let (seed, next) = match candidate {
        Candidate::Available => (Peer::resume_on(retained.expect("same endpoint")), original),
        Candidate::Replace(replacement) => {
            quiet(&replacement);
            let seed = Peer::resume_on(replacement);
            assert_ne!(seed.port(), peers[0].address.port());
            let next = tracker.update(&seed);
            (seed, next)
        }
        Candidate::Private(_) | Candidate::Gone => {
            poll("waiting for the station minimum", || {
                let view = app.task_view(task).expect("station minimum");
                matches!(view.status.discovery, Discovery::Waiting(remaining) if !remaining.is_zero()).then_some(())
            });
            assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
            tracker.quiet();
            if let Some(queue) = retained {
                quiet(&queue);
            }
            return;
        }
    };
    let started = Instant::now();
    poll("completion without playback or a remaining wait", || {
        assert!(started.elapsed() < WAIT, "no completion after withdrawal");
        let view = app.task_view(task).expect("observation");
        view.record.completion().filter(|value| {
            value.all_verified()
                && view.status.activity == Activity::Idle
                && !matches!(
                    view.status.discovery,
                    Discovery::Failed(_) | Discovery::Waiting(_)
                )
        })
    });
    let reader = app.open_reader(task, file(), WAIT).expect("read remainder");
    assert_eq!(reader.read_at(0, &mut bytes, WAIT), Ok(ReadStatus::Ready));
    reader.cancel();
    assert_eq!(bytes, peer::payload());
    assert_eq!(seed.peer_id(), Some(next));
    let after = app.task_view(task).expect("same writer").record;
    assert_eq!(
        active_execution(&db.path().join("tasks.db"), task),
        execution
    );
    assert_eq!(before.selection, after.selection);
    assert_eq!(after.control_version, current);
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(seed.finish_resume(), (bytes.len() - PARTIAL, 0));
    tracker.quiet();
}
