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
        NetworkLimits::new(150, 2048, 4096).expect("limits"),
    )
    .expect("transport")
}

fn refuse(host: &ManagedProfile) {
    let request = NetworkSettings::new(
        [OutboundTcp, HttpTracker, Dht, Listen].into(),
        NetworkLimits::new(1, 1, 1).expect("limits"),
    )
    .expect("unsupported");
    assert_eq!(
        host.configure_network(request, NetworkConditions::default()),
        Err(ProfileError::UnsupportedNetwork([Dht, Listen].into()))
    );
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
    let accepted = host
        .configure_network(saved(), Default::default())
        .expect("confirm");
    if env::var(CASE).expect("cut") == "1" {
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
    for cut in 0..=1 {
        let db = Database::temporary();
        let root = ManagedDir::new().expect("root");
        let frame = owner::kill_frame(&db.path(), root.path(), TEST, cut);
        let (raw, network_version) = frame.split_once(' ').expect("cut");
        let task = TaskId::new(raw.parse().expect("number")).expect("task");
        assert_eq!(network_version, "2");
        for _ in 0..2 {
            let host = reopen(&db.path(), root.path());
            let app = client(&host);
            assert_eq!(host.network_settings(), Ok(saved()));
            refuse(&host);
            assert_eq!(host.network_settings(), Ok(saved()));
            app.resume(task, None).expect("start");
            eventually(|| {
                let view = app.task_view(task).expect("view");
                running(&view)
                    && view.status.activity == Activity::Blocked(TaskBlocker::NetworkConfirmation)
            });
            let same = host
                .configure_network(saved(), Default::default())
                .expect("confirm");
            assert_eq!(same.policy().network_version().get(), 2);
            assert_eq!(
                host.configure_network(saved(), Default::default()),
                Ok(same)
            );
            assert_eq!(
                host.shutdown(Duration::from_secs(15)),
                Ok(ShutdownState::Clean)
            );
        }
    }
}
