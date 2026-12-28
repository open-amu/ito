//! A route replacement discards every queued address. Advertise a
//! different seed only on the next tracker request from the same writer.

use super::*;
use ito_profile::NetworkConditions;

#[test]
fn isolated_wan_a_managed_writer_reconnects_before_the_regular_tracker_interval() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let _slot = slots::Slot::acquire();
    for change in [
        Change::Pause,
        Change::Switch,
        Change::Limits,
        Change::LongMinimum,
    ] {
        reconnect(change);
    }
    eprintln!("ITO_LINK managed_reconnect=passed");
}

enum Change {
    Pause,
    Switch,
    Limits,
    LongMinimum,
}

fn reconnect(change: Change) {
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let mut host = ManagedProfile::create(options(&db, &root)).expect("profile");
    let app = client(&host);
    let tracker = Tracker::new();
    let partial = Peer::partial();
    let selected = select(&app, &tracker);
    ready(&app, selected);
    let task = selected.task;
    let before = app.task(task).expect("initial choice");
    host.configure_network(network(), Default::default())
        .expect("first route");
    let minimum = if matches!(change, Change::LongMinimum) {
        1800
    } else {
        2
    };
    let original = tracker.start_long(&partial, minimum);
    let mut reader = app.open_reader(task, file()).expect("prefix");
    let mut bytes = vec![0; peer::payload().len()];
    assert_eq!(
        reader.read_at(0, &mut bytes[..PARTIAL], WAIT),
        Ok(ReadStatus::Ready)
    );
    reader.close().expect("close prefix");
    assert_eq!(partial.peer_id(), Some(original));
    assert!(!partial.disconnected());
    let request = || app.request().expect("request");
    let current = match change {
        Change::Pause => {
            let pause = request();
            let paused = accepted(|| app.pause(pause, task, selected.control_version));
            poll("confirmed pause", || {
                app.task(task)
                    .expect("pause")
                    .writers()
                    .all_paused()
                    .then_some(())
            });
            tracker.quiet();
            let resume = request();
            accepted(|| app.resume(resume, task, paused.control_version))
        }
        Change::Switch => {
            host.configure_network(
                network(),
                NetworkConditions {
                    switching: true,
                    ..Default::default()
                },
            )
            .expect("switch");
            poll("withdrawn", || partial.disconnected().then_some(()));
            tracker.quiet();
            host.configure_network(network(), Default::default())
                .expect("return");
            selected
        }
        Change::Limits | Change::LongMinimum => {
            let limits = NetworkLimits::new(8, 2_000_000, 1_000_000).expect("lower limit");
            let settings = NetworkSettings::new(network().capabilities(), limits).expect("limits");
            host.configure_network(settings, Default::default())
                .expect("change");
            selected
        }
    };
    poll("old peer detached", || partial.disconnected().then_some(()));
    let port = partial.port();
    assert_eq!(partial.finish(), PARTIAL);
    let old = Tracker::bind(port);
    if matches!(change, Change::LongMinimum) {
        poll("waiting for the station minimum", || {
            (app.blocker(task) == Ok(Some(TaskBlocker::TrackerInterval))).then_some(())
        });
        assert_eq!(host.close(WAIT), Ok(ShutdownState::Clean));
        tracker.quiet();
        old.quiet();
        return;
    }
    let seed = Peer::resume();
    let next = tracker.update(&seed);
    poll("completion without playback or a remaining wait", || {
        app.completion(task)
            .expect("observation")
            .filter(|value| value.all_verified() && app.blocker(task) == Ok(None))
    });
    let mut reader = app.open_reader(task, file()).expect("read remainder");
    assert_eq!(reader.read_at(0, &mut bytes, WAIT), Ok(ReadStatus::Ready));
    reader.close().expect("release");
    assert_eq!(bytes, peer::payload());
    assert_eq!(seed.peer_id(), Some(next));
    let after = app.task(task).expect("same writer");
    assert_eq!(before.execution(), after.execution());
    assert_eq!(before.confirmed_selection(), after.confirmed_selection());
    assert_eq!(after.control_version(), current.control_version);
    assert_eq!(host.close(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(seed.finish_resume(), (bytes.len() - PARTIAL, 0));
    tracker.quiet();
    old.quiet();
}
