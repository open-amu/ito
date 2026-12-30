//! Empty trust paths apply to one child process. They must not interfere
//! with other TLS tests or prevent local access to a managed profile.

use super::*;
use ito_domain::NetworkCapability::HttpsTracker;
use std::process::Command;

#[test]
fn missing_system_roots_block_only_the_task_that_needs_https() {
    const CHILD: &str = "ITO_TEST_EMPTY_TRUST";
    if std::env::var_os(CHILD).is_none() {
        let trust = tempfile::tempdir().expect("empty trust directory");
        let file = trust.path().join("empty.pem");
        std::fs::write(&file, []).expect("empty bundle");
        let result = Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "profile::keys::trust::missing_system_roots_block_only_the_task_that_needs_https",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("SSL_CERT_FILE", file)
            .env("SSL_CERT_DIR", trust.path())
            .output()
            .expect("child");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            String::from_utf8_lossy(&result.stdout)
                .lines()
                .any(|line| line == "TRUST_OK")
        );
        return;
    }
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let backup = db.path().join("backup.db");
    let keys = Arc::new(Keys::default());
    let opts = ProfileOptions::new(db.path().join("tasks.db"), root.path())
        .keys(keys.clone(), KeyVersion::new(1).expect("key version"))
        .resolver(keys.clone());
    let profile = ManagedProfile::create(opts.clone()).expect("create without trust");
    profile.backup(&backup).expect("backup");
    profile.shutdown(Duration::from_secs(20)).expect("close");
    let profile = ManagedProfile::open(opts.clone()).expect("reopen without trust");
    let app = client(&profile);
    let plain = create(&app, false);
    let mut bytes = pieces::metadata();
    bytes.truncate(bytes.len() - 2);
    bytes.extend_from_slice(b"7:privatei1eee");
    let (info, mut sources) = Metainfo::extract(&bytes).expect("torrent");
    assert!(info.is_private());
    sources
        .push(SourceKind::Tracker, 0, "https://tracker.invalid/announce")
        .expect("site");
    let add = request(&app);
    let row = app.create(add, &info, &sources).expect("create");
    let select = request(&app);
    let picked = app
        .select(select, row.task, row.control_version, &[file(2)])
        .expect("select");
    for task in [plain, row.task] {
        eventually(|| running(&app.task_view(task).expect("task")));
    }
    let policy = NetworkSettings::new(
        [OutboundTcp, HttpsTracker].into(),
        NetworkLimits::new(16, 65_536, 8_192).expect("rates"),
    )
    .expect("HTTPS");
    profile
        .configure_network(policy, Default::default())
        .expect("confirm");
    eventually(|| app.task_view(plain).expect("plain").status.activity == Activity::Transferring);
    eventually(|| {
        app.task_view(row.task)
            .expect("private tracker")
            .status
            .discovery
            == Discovery::Failed(DiscoveryIssue::Trust)
    });
    assert_eq!(DiscoveryIssue::Trust.action(), TaskAction::CheckTrust);
    assert!(!keys.queried.load(Ordering::Acquire));
    let remove = request(&app);
    app.remove(remove, row.task, picked.control_version)
        .expect("remove");
    eventually(|| app.task_view(row.task).expect("task").record.released);
    assert_eq!(
        profile.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
    let restored = ManagedProfile::restore(opts, &backup).expect("restore without trust");
    assert_eq!(
        restored.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
    println!("TRUST_OK");
}
