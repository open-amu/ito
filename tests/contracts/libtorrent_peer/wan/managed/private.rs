//! The application supplies only a cache, two sealed sites and policy.
//! Session recovery, site replacement and peer discovery run autonomously.

use super::{super::tls::Dns, *};
use ito_domain::NetworkCapability::HttpsTracker;
use std::sync::atomic::Ordering;

pub(in crate::wan) fn on_failure(first: u16, filtered: bool) {
    let second: u16 = std::env::var("ITO_WAN_TLS_SECOND")
        .expect("second origin")
        .parse()
        .expect("port");
    let _slot = slots::Slot::acquire();
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let dns = Arc::new(Dns::default());
    let profile =
        ManagedProfile::create(options(&db, &root).resolver(dns.clone())).expect("create");
    let app = client(&profile);
    let seed = Peer::site();
    let (info, mut sources) = Metainfo::extract(&peer::private()).expect("private torrent");
    assert!(info.is_private());
    for (tier, port, key) in [(0, first, "synthetic%2Fsealed"), (1, second, "secondary")] {
        let name = if filtered && tier == 0 {
            "[::1]"
        } else {
            "tracker.invalid"
        };
        let endpoint = format!(
            "https://{name}:{port}/announce?passkey={key}&fixture={}",
            seed.port()
        );
        sources
            .push(SourceKind::Tracker, tier, &endpoint)
            .expect("site");
    }
    let add = app.request().expect("create key");
    let created = app.create(add, &info, &sources).expect("create");
    let choose = app.request().expect("select key");
    let task = app
        .select(choose, created.task, created.control_version, &[file()])
        .expect("select");
    ready(&app, task);
    assert_eq!(dns.0.load(Ordering::Relaxed), 0);
    let policy = NetworkSettings::new(
        [OutboundTcp, HttpsTracker].into(),
        NetworkLimits::new(16, 2_000_000, 1_000_000).expect("rates"),
    )
    .expect("private HTTPS");
    profile
        .configure_network(policy, Default::default())
        .expect("confirm network");
    let deadline = Instant::now() + WAIT;
    loop {
        let view = app.task_view(task.task).expect("transfer");
        if view
            .record
            .completion()
            .is_some_and(|sample| sample.all_verified())
            && view.status.activity == Activity::Idle
            && !matches!(
                view.status.discovery,
                Discovery::Failed(_) | Discovery::Waiting(_)
            )
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "private task stalled after {} lookups at {:?}",
            dns.0.load(Ordering::Relaxed),
            view.status
        );
        std::thread::yield_now();
    }
    assert_eq!(dns.0.load(Ordering::Relaxed), if filtered { 1 } else { 2 });
    let reader = app.open_reader(task.task, file(), WAIT).expect("reader");
    let expected = peer::payload();
    let mut buffer = vec![0; expected.len()];
    assert_eq!(reader.read_at(0, &mut buffer, WAIT), Ok(ReadStatus::Ready));
    assert_eq!(buffer, expected);
    reader.cancel();
    assert_eq!(profile.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(seed.finish(), expected.len());
}
