//! Dropping an offline profile need not wait for its coordinator. The
//! remaining native sessions must not change the process's exit status.

use crate::wan::{
    ManagedDir,
    managed::{add, client, options, ready},
    peer,
};
use ito_profile::{ManagedProfile, NetworkSettings};
use std::{env, os::unix::process::ExitStatusExt, process::Command};

#[test]
fn process_exit_with_an_offline_writer_preserves_return_and_panic_status() {
    const CHILD: &str = "ITO_OFFLINE_WRITER_EXIT";
    const TEST: &str =
        "wan::managed::exit::process_exit_with_an_offline_writer_preserves_return_and_panic_status";
    if let Some(mode) = env::var_os(CHILD) {
        let db = ManagedDir::new().expect("database");
        let root = ManagedDir::new().expect("root");
        let host = ManagedProfile::create(options(&db, &root)).expect("offline profile");
        // The supervisor removes both directories after exit. No deletion
        // of live files or wait for cleanup can mask the shutdown race.
        let _ = (db.keep(), root.keep());
        let app = client(&host);
        ready(&app, add(&app, &peer::private()));
        assert_eq!(
            host.network_policy()
                .map(|snapshot| snapshot.policy().settings()),
            Ok(NetworkSettings::CLOSED)
        );
        eprintln!("OFFLINE_WRITER_READY");
        if mode == "panic" {
            panic!("intentional panic after offline verification");
        }
        assert_eq!(mode, "return");
        return;
    }

    let statuses = ["return", "panic"].map(|mode| {
        let workspace = ManagedDir::new().expect("child workspace");
        let child = Command::new(env::current_exe().expect("contract binary"))
            .args(["--exact", TEST, "--nocapture", "--test-threads=1"])
            .env(CHILD, mode)
            .env("TMPDIR", workspace.path())
            .output()
            .expect("offline process");
        let report = String::from_utf8_lossy(&child.stderr);
        assert!(report.lines().any(|line| line == "OFFLINE_WRITER_READY"));
        assert_eq!(
            report.contains("intentional panic after offline verification"),
            mode == "panic"
        );
        (child.status.code(), child.status.signal())
    });
    assert_eq!(statuses, [(Some(0), None), (Some(101), None)]);
}
