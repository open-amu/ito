//! A funded peer may consume its descriptor at any point. Keep the whole
//! grant occupied until all eight writers and the reopened profile close.

use super::{Child, isolated};
use crate::{
    AddOptions, Binding, ControlVersion, Desired, FileChoice, FileId, ManagedProfile,
    NetworkCapability, NetworkLimits, NetworkSettings, ProfileClient, ProfileOptions,
    ShutdownState, Torrent,
    fixture::{TORRENT, eventually, host_id, profile},
    playback::tests::driver,
};
use ito_ports::network::{NetworkDriver, NetworkInspection, NetworkSessionStore};
use std::{collections::BTreeSet, fs::File, process::Command, time::Duration};

const CLOSE: Duration = Duration::from_secs(15);

// Read the limit inherited on exec without changing either limit.
fn check_soft_limit() {
    let result = Command::new("/bin/sh")
        .args(["-c", "ulimit -S -n"])
        .output()
        .expect("read inherited descriptor limit");
    assert!(result.status.success(), "{result:?}");
    assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), "256");
}

fn running(app: &ProfileClient, large: bool) -> Vec<(Binding, ControlVersion)> {
    let (torrent, choice) = if large {
        use std::fmt::Write;
        let mut raw = String::from("d4:infod5:filesl");
        for index in 0..257 {
            write!(raw, "d6:lengthi1e4:pathl8:{index:04}.mkvee").expect("file");
        }
        raw.push_str("e4:name4:Show12:piece lengthi16384e6:pieces20:01234567890123456789ee");
        (
            Torrent::parse(raw.as_bytes()).expect("large task"),
            FileChoice::All,
        )
    } else {
        let file = FileId::new(2).expect("one-byte payload");
        (
            Torrent::parse(TORRENT).expect("torrent without tracker addresses"),
            FileChoice::Only(vec![file]),
        )
    };
    let queued: Vec<_> = (0..8)
        .map(|_| {
            app.add(
                host_id(),
                &torrent,
                AddOptions::new(choice.clone()).paused(),
            )
            .expect("independent choice")
        })
        .collect();
    let started: Vec<_> = queued
        .into_iter()
        .map(|row| {
            let version = app
                .resume(row.task, Some(row.control_version))
                .expect("resume");
            (row.task, version)
        })
        .collect();
    eventually(|| {
        started.iter().all(|&(id, version)| {
            let task = app.task(id).expect("running task");
            task.control_version() == version
                && task.checkpoint_serial().is_some()
                && task.confirmed_selection().is_some()
                && task.completion().is_some_and(|c| !c.wanted_complete())
                && !task.rechecking()
                && task
                    .writers()
                    .bindings()
                    .any(|binding| task.writers().binding_paused(binding) == Some(false))
        })
    });
    started
        .into_iter()
        .map(|(id, version)| {
            let task = app.task(id).expect("active");
            let binding = task.writers().bindings().next().expect("writer");
            (binding, version)
        })
        .collect()
}

// The stored policy alone cannot prove that a session accepted its share.
// Compare all eight physical readbacks against one stable publication.
fn verify_grants(
    app: &ProfileClient,
    writers: &[(Binding, ControlVersion)],
    effective: NetworkSettings,
) {
    let store = &app.shared.store;
    let snapshot = |binding| {
        store
            .session_snapshot(store.history(), binding)
            .expect("network snapshot")
    };
    let total = effective.limits().expect("profile budget").connections();
    let expected = NetworkSettings::new(
        effective.capabilities(),
        NetworkLimits::new(Some(total / 8), None, None).expect("one positive share"),
    )
    .expect("outbound session");
    eventually(|| {
        let first = snapshot(writers[0].0);
        if first.policy.budget_shares().get() != 8 || !first.status.settled {
            return false;
        }
        assert_eq!(first.policy.settings(), effective);
        let mut used = 0;
        for &(binding, version) in writers {
            let current = snapshot(binding);
            let Some(record) = &current.status.latest else {
                return false;
            };
            let action = &record.action;
            if current.policy != first.policy
                || current.status.published != first.status.published
                || !current.status.covers(action)
                || action.needs_activation()
                || action.settings() == NetworkSettings::CLOSED
            {
                return false;
            }
            assert_eq!(action.policy, first.policy);
            assert_eq!(action.binding, binding);
            assert_eq!(action.control_version, version);
            assert!(action.permitted(&current.facts));
            let task = binding.attempt.execution.task;
            let proof = match driver(app, task).inspect_network(action) {
                NetworkInspection::Pending => return false,
                NetworkInspection::Observed(proof) => proof,
                other => panic!("lost a published route: {other:?}"),
            };
            assert!(proof.matches(action));
            assert_eq!(proof.actual, expected);
            assert_eq!(proof.connections, Default::default());
            used += proof.actual.limits().expect("open").connections();
        }
        let end = snapshot(writers[0].0);
        assert_eq!(used, total - total % 8);
        first.policy == end.policy && first.status == end.status
    });
}

#[test]
fn eight_writers_with_a_full_peer_budget_can_pause_and_release_at_256_descriptors() {
    isolated(
        "budget::eight_writers_with_a_full_peer_budget_can_pause_and_release_at_256_descriptors",
        Child::Current,
        || exercise(false),
    );
}

#[test]
fn eight_large_tasks_keep_every_member_at_256_descriptors() {
    isolated(
        "budget::eight_large_tasks_keep_every_member_at_256_descriptors",
        Child::Current,
        || exercise(true),
    );
}

fn exercise(large: bool) {
    check_soft_limit();
    let (_sessions, temp, host, app) = profile();
    let writers = running(&app, large);
    let requested = NetworkSettings::new(
        [
            NetworkCapability::OutboundTcp,
            NetworkCapability::HttpTracker,
        ]
        .into(),
        NetworkLimits::default(),
    )
    .expect("tracked TCP without any sources");
    assert_eq!(
        requested.limits(),
        NetworkLimits::new(Some(500), None, None)
    );
    let confirmed = host
        .configure_network(requested, Default::default())
        .expect("confirm");
    let effective = confirmed.policy().settings();
    let total = effective.limits().expect("usable network").connections();
    assert_eq!(effective.capabilities(), requested.capabilities());
    let limits = effective.limits().expect("confirmation");
    assert_eq!(limits, NetworkLimits::default().with_handle_limit(total));
    assert_eq!(limits.requested_connections(), 500);
    assert_eq!(limits.handle_limit(), Some(total));
    assert_eq!(
        host.network_policy()
            .map(|snapshot| snapshot.policy().settings()),
        Ok(effective)
    );
    assert_eq!(
        host.configure_network(effective, Default::default())
            .expect("repeat")
            .policy(),
        confirmed.policy()
    );
    assert!((8..256).contains(&total), "effective total {total}");
    check_soft_limit();
    // Charge even the remainder that division left unassigned. No tracker
    // URL, explicit peer, listener or discovery socket is needed.
    let held: Vec<_> = (0..total)
        .map(|_| File::open("/dev/null").expect("one descriptor per allowed peer"))
        .collect();
    verify_grants(&app, &writers, effective);
    let mut paths = BTreeSet::new();
    for &(binding, _) in &writers {
        let task = binding.attempt.execution.task;
        let entries = app.files(task).expect("audit under peer pressure");
        let mut selected = entries.into_iter().filter(|file| file.selected);
        let file = selected.next().expect("selected payload");
        if large {
            let rest: Vec<_> = selected.collect();
            assert_eq!(rest.len(), 256);
            assert!(rest.iter().all(|member| !member.missing));
            assert_eq!(file.file_id.get(), 1);
        } else {
            assert!(selected.next().is_none());
            assert_eq!(file.file_id.get(), 2);
        }
        assert_eq!(file.bytes, 1);
        assert!(!file.missing);
        let path = file.saved_path.expect("authorized location");
        let opened = File::open(&path).expect("open the selected file");
        assert!(opened.metadata().expect("stat").is_file());
        assert!(paths.insert(path));
    }
    assert_eq!(paths.len(), 8);
    let mut removed = Vec::new();
    for (binding, version) in writers {
        let task = binding.attempt.execution.task;
        let paused = app.pause(task, Some(version)).expect("pause");
        eventually(|| {
            let row = app.task(task).expect("paused writer");
            row.control_version() == paused
                && row.desired() == Desired::Paused
                && row.writers().binding_paused(binding) == Some(true)
        });
        let version = app.remove(task, Some(paused)).expect("remove");
        eventually(|| app.task(task).expect("released").is_released());
        removed.push((task, version));
    }
    assert_eq!(host.shutdown(CLOSE), Ok(ShutdownState::Clean));
    check_soft_limit();
    let options = ProfileOptions::new(temp.path().join("db/tasks.db"), temp.path().join("output"))
        .expected(host.profile_id());
    let reopened = ManagedProfile::open(options).expect("reopen under pressure");
    let next = reopened.client(app.scope().principal).expect("same owner");
    for (task, version) in removed {
        let row = next.task(task).expect("durable removal");
        assert_eq!(row.control_version(), version);
        assert_eq!(row.desired(), Desired::Removed);
        assert!(row.is_released());
        assert!(next.files(task).expect("no custody").is_empty());
    }
    assert_eq!(reopened.shutdown(CLOSE), Ok(ShutdownState::Clean));
    check_soft_limit();
    drop(held);
}

#[test]
fn selected_files_reduce_the_grant_until_both_groups_release() {
    isolated(
        "budget::selected_files_reduce_the_grant_until_both_groups_release",
        Child::Current,
        || {
            use std::fmt::Write;
            let (_sessions, _temp, host, app) = profile();
            let mut raw = String::from("d4:infod5:filesl");
            for index in 0..32 {
                write!(raw, "d6:lengthi1e4:pathl8:{index:04}.mkvee").expect("file name");
            }
            raw.push_str("e4:name4:Show12:piece lengthi16384e6:pieces20:01234567890123456789ee");
            let torrent = Torrent::parse(raw.as_bytes()).expect("32 files");
            let settings = NetworkSettings::new(
                [
                    NetworkCapability::OutboundTcp,
                    NetworkCapability::HttpTracker,
                ]
                .into(),
                NetworkLimits::default(),
            )
            .expect("traffic");
            let policy = host
                .configure_network(settings, Default::default())
                .expect("confirm");
            let initial = policy.policy().settings().limits().expect("limits");
            let first = app
                .add(host_id(), &torrent, AddOptions::new(FileChoice::All))
                .expect("select all");
            let current = || {
                host.network_policy()
                    .map(|snapshot| snapshot.policy().settings())
                    .expect("budget")
                    .limits()
                    .expect("requested")
            };
            eventually(|| {
                let task = app.task(first.task).expect("active");
                task.confirmed_selection().is_some() && !task.rechecking()
            });
            let recalculated = host
                .configure_network(settings, Default::default())
                .expect("refresh");
            let reduced = current();
            assert_eq!(recalculated.policy().settings().limits(), Some(reduced));
            assert!(reduced.connections() < initial.connections());
            assert_eq!(reduced.requested_connections(), 500);
            assert_eq!(reduced.handle_limit(), Some(reduced.connections()));
            let paused = app.pause(first.task, None).expect("pause");
            eventually(|| {
                let task = app.task(first.task).expect("paused");
                task.writers()
                    .bindings()
                    .any(|b| task.writers().binding_paused(b) == Some(true))
            });
            assert_eq!(current(), reduced);
            let keep = torrent.files()[0].file_id;
            app.select(first.task, Some(paused), &[keep])
                .expect("replace selection");
            eventually(|| {
                let task = app.task(first.task).expect("new selection");
                task.confirmed_selection() == task.latest_selection() && current() == initial
            });
            app.remove(first.task, None).expect("release");
            eventually(|| app.task(first.task).expect("removed").is_released());
            assert_eq!(host.shutdown(CLOSE), Ok(ShutdownState::Clean));
            check_soft_limit();
        },
    );
}
