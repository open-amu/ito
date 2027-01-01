//! The saved policy survives loss of the application reply. Confirmation
//! belongs to the open host, even if the next edit would change nothing.

use super::*;
use ito_profile::{NetworkCapability::*, NetworkConditions, NetworkLimits, NetworkSettings};
use std::io::{self, Write};

const TEST: &str =
    "profile::faults::network::a_kill_preserves_the_totals_without_granting_access_on_reopen";

fn saved() -> NetworkSettings {
    NetworkSettings::new(
        [OutboundTcp, HttpTracker].into(),
        NetworkLimits::new(Some(150), Some(2048), Some(4096)).expect("limits"),
    )
    .expect("transport")
}

fn refuse(host: &ManagedProfile) {
    let request = NetworkSettings::new(
        [OutboundTcp, HttpTracker, Dht, Pex, Proxy, LocalDiscovery].into(),
        NetworkLimits::new(Some(1), Some(1), Some(1)).expect("limits"),
    )
    .expect("unsupported");
    assert_eq!(
        host.configure_network(request, NetworkConditions::default()),
        Err(ProfileError::UnsupportedNetwork(
            [Proxy, LocalDiscovery].into()
        ))
    );
}

fn totals(cut: usize) -> (NetworkSettings, Option<NetworkSettings>) {
    let open = |down, up| {
        let limits = NetworkLimits::new(Some(12), down, up).expect("rates");
        NetworkSettings::new(saved().capabilities(), limits).expect("outbound")
    };
    let unlimited = open(None, None);
    match cut {
        0 | 1 => (saved(), None),
        2 => (saved(), Some(unlimited)),
        3 => (unlimited, None),
        4 => (unlimited, Some(open(None, Some(4096)))),
        5 => (unlimited, Some(open(Some(2048), None))),
        6 => (unlimited, Some(saved())),
        _ => unreachable!(),
    }
}

fn change(database: &Path, root: &Path) -> ! {
    let host = ManagedProfile::create(ProfileOptions::new(database, root)).expect("open");
    let app = client(&host);
    let task = app
        .add(
            HostTaskId::from_bytes([41; 16]),
            &torrent(),
            only(2).paused(),
        )
        .expect("task")
        .task;
    let cut = env::var(CASE).expect("cut").parse().expect("index");
    let (before, after) = totals(cut);
    let mut accepted = host
        .configure_network(before, Default::default())
        .expect("confirm");
    if let Some(settings) = after {
        accepted = host
            .configure_network(settings, Default::default())
            .expect("replace rates");
    }
    if cut == 1 {
        refuse(&host);
    }
    println!(
        "\n{}{} {}",
        owner::READY,
        task.get(),
        accepted.policy().network_version().get()
    );
    io::stdout().flush().expect("saved");
    crash::hold_until_killed()
}

#[test]
fn a_kill_preserves_the_totals_without_granting_access_on_reopen() {
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("root");
        change(Path::new(&database), Path::new(&root));
    }
    for cut in 0..=6 {
        let (before, after) = totals(cut);
        let expected = after.unwrap_or(before);
        let version = if after.is_some() { 3 } else { 2 };
        let db = Database::temporary();
        let root = ManagedDir::new().expect("root");
        let frame = owner::kill_frame(&db.path(), root.path(), TEST, cut);
        let (raw, network_version) = frame.split_once(' ').expect("cut");
        let task = TaskId::new(raw.parse().expect("number")).expect("task");
        assert_eq!(network_version, version.to_string());
        for _ in 0..2 {
            let host = reopen(&db.path(), root.path());
            let app = client(&host);
            assert_eq!(
                host.network_policy()
                    .map(|snapshot| snapshot.policy().settings()),
                Ok(expected)
            );
            refuse(&host);
            assert_eq!(
                host.network_policy()
                    .map(|snapshot| snapshot.policy().settings()),
                Ok(expected)
            );
            app.resume(task, None).expect("start");
            eventually(|| {
                let view = app.task_view(task).expect("view");
                running(&view)
                    && view.status.activity == Activity::Blocked(TaskBlocker::NetworkConfirmation)
            });
            let same = host
                .configure_network(expected, Default::default())
                .expect("confirm");
            assert_eq!(same.policy().network_version().get(), version);
            assert_eq!(
                host.configure_network(expected, Default::default()),
                Ok(same)
            );
            assert_eq!(
                host.shutdown(Duration::from_secs(15)),
                Ok(ShutdownState::Clean)
            );
        }
    }
}

// A saved switch and even a live lookup before the crash give no
// authority to the next open. Never call the system resolver here.
#[test]
fn a_kill_during_dht_bootstrap_requires_confirmation_on_every_reopen() {
    use ito_profile::{Discovery, MAX_DNS_ANSWERS, Resolver, TrackerError};
    use std::{
        net::Ipv4Addr,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };
    const CUT: &str = "profile::faults::network::a_kill_during_dht_bootstrap_requires_confirmation_on_every_reopen";

    struct Cache(AtomicBool);

    impl Resolver for Cache {
        fn lookup(
            &self,
            host: &str,
            _: &mut [Ipv4Addr; MAX_DNS_ANSWERS],
        ) -> Result<usize, TrackerError> {
            assert_eq!(host, "bootstrap.invalid");
            self.0.store(true, Ordering::Release);
            Err(TrackerError::Busy)
        }
    }

    let settings = NetworkSettings::new(
        [OutboundTcp, Dht, Pex].into(),
        NetworkLimits::new(Some(16), Some(65536), Some(8192)).expect("limits"),
    )
    .expect("DHT and PEX");
    let cache = Arc::new(Cache(AtomicBool::new(false)));
    let options = |database: &Path, root: &Path| {
        ProfileOptions::new(database, root)
            .resolver(cache.clone())
            .dht_bootstrap(&["bootstrap.invalid:6881"])
            .expect("private cache")
    };
    let wait = |app: &ProfileClient, task| {
        eventually(|| {
            let view = app.task_view(task).expect("writer");
            cache.0.load(Ordering::Acquire)
                && view.status.discovery == Discovery::Waiting(Duration::ZERO)
                && view
                    .status
                    .network
                    .is_some_and(|review| review.settings() == settings)
        });
    };
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("root");
        let host =
            ManagedProfile::create(options(Path::new(&database), Path::new(&root))).expect("open");
        let app = client(&host);
        let task = app.add(host_id(), &torrent(), only(2)).expect("task").task;
        host.configure_network(settings, Default::default())
            .expect("authorize");
        wait(&app, task);
        println!("\n{}{}", owner::READY, task.get());
        io::stdout().flush().expect("pending");
        crash::hold_until_killed()
    }

    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let frame = owner::kill_frame(&db.path(), root.path(), CUT, 0);
    let task = TaskId::new(frame.parse().expect("number")).expect("task");
    for _ in 0..2 {
        cache.0.store(false, Ordering::Release);
        let host = ManagedProfile::open(options(&db.path(), root.path())).expect("handoff");
        let app = client(&host);
        assert_eq!(
            host.network_policy()
                .map(|snapshot| snapshot.policy().settings()),
            Ok(settings)
        );
        eventually(|| {
            let view = app.task_view(task).expect("view");
            assert_eq!(view.status.discovery, Discovery::Off);
            assert_eq!(view.status.network, None);
            running(&view)
                && view.status.activity == Activity::Blocked(TaskBlocker::NetworkConfirmation)
        });
        assert!(!cache.0.load(Ordering::Acquire));
        host.configure_network(settings, Default::default())
            .expect("fresh confirmation");
        wait(&app, task);
        assert_eq!(
            host.shutdown(Duration::from_secs(15)),
            Ok(ShutdownState::Clean)
        );
    }
}
