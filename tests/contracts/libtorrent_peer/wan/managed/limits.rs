//! Start the clock only after the replacement peer has a block request.
//! The sender can fill a socket buffer faster than the receiver's ceiling.

use super::*;
use ito_domain::TaskLimits;
use ito_profile::TaskEdit;
use rusqlite::{Connection, OpenFlags};

const RATE: u32 = 24 * 1024;

// The sealed allocation must belong to exactly one active writer. Include
// the session epoch as well as the execution generation in the comparison.
pub(super) fn owner(db: &ManagedDir, expected: NetworkLimits) -> [u64; 5] {
    Connection::open_with_flags(db.path().join("tasks.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("independent allocation observer")
        .query_row(
            "SELECT e.execution_id, e.generation, b.instance_id, b.instance_epoch, b.binding_id,
                    a.session_connections, a.session_download, a.session_upload,
                    (SELECT count(*) FROM tracker_allocations)
             FROM tracker_allocations a JOIN bindings b USING(binding_id)
             JOIN executions e USING(execution_id) WHERE e.active=1 AND b.active=1",
            [],
            |row| {
                assert_eq!(row.get::<_, u32>(8)?, 1);
                assert_eq!(
                    NetworkLimits::new(Some(row.get(5)?), Some(row.get(6)?), Some(row.get(7)?)),
                    Some(expected)
                );
                Ok([
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ])
            },
        )
        .expect("allocated writer")
}

#[test]
fn isolated_wan_managed_task_limits_restrict_the_same_session_during_transfer() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let _slot = slots::Slot::acquire();
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let host = ManagedProfile::create(options(&db, &root)).expect("profile");
    let app = client(&host);
    let tracker = Tracker::new();
    let selected = select(&app, &tracker);
    ready(&app, selected);
    let task = selected.task;
    let (partial, old) = Peer::reconnectable(false);
    host.configure_network(network(), Default::default())
        .expect("first grant");
    let first = tracker.start_long(&partial, 2);
    let before = poll("unrestricted prefix", || {
        let view = app.task_view(task).expect("prefix");
        (view.status.verified?.bytes == PARTIAL as u64
            && view.status.sharing.totals?.downloaded_bytes() == PARTIAL as u64)
            .then_some(view.record)
    });
    assert_eq!(partial.peer_id(), Some(first));
    let writer = owner(&db, network().limits().expect("initial rates"));
    let (release, requested, seed) = Peer::topic_seed(*peer::HASH);
    // Wake the seed before its join guard runs if an assertion fails.
    let gate = release;
    assert_ne!(seed.port(), partial.port());
    drop(old);
    let limits = TaskLimits::new(Some(3), Some(RATE), Some(65536)).expect("task limits");
    let edit = || TaskEdit::Limits(limits);
    let version = app
        .configure_task(task, edit(), Some(selected.control_version))
        .expect("edit a running download");
    assert_eq!(version.get(), selected.control_version.get() + 1);
    assert_eq!(app.configure_task(task, edit(), Some(version)), Ok(version));
    poll("superseded grant", || partial.disconnected().then_some(()));
    assert_eq!(partial.finish(), PARTIAL);
    // Check the retained prefix before admitting the replacement peer.
    // Do not let the receiver accrue credit during database reads.
    let expected = NetworkLimits::new(Some(3), Some(RATE), Some(65536)).expect("intersected rates");
    poll("accepted limits and retained prefix", || {
        let view = app.task_view(task).expect("active task");
        assert_eq!(view.record.control_version, version);
        assert_eq!(view.record.selection, before.selection);
        assert!(!view.record.recheck_requested);
        (view.status.activity == Activity::Transferring
            && view.status.network?.settings().limits() == Some(expected)
            && view.status.verified?.bytes == PARTIAL as u64
            && view.status.sharing.totals?.downloaded_bytes() == PARTIAL as u64)
            .then_some(())
    });

    assert_eq!(owner(&db, expected), writer);
    let payload = peer::payload();
    let bytes = payload.len() - PARTIAL;
    let next = tracker.update(&seed);
    requested
        .recv_timeout(WAIT)
        .expect("first request on replacement grant");
    assert_eq!(seed.peer_id(), Some(next));
    assert_eq!(seed.bytes(), 0);
    let start = Instant::now();
    gate.send(()).expect("allow responses");
    let elapsed = poll("received payload within task ceiling", || {
        let view = app.task_view(task).expect("qualified counters");
        let elapsed = start.elapsed();
        assert!(elapsed < WAIT, "limited transfer stalled");
        let received = view.status.sharing.totals?.downloaded_bytes();
        assert!(received <= payload.len() as u64);
        if received > PARTIAL as u64 {
            // The old allowance drains on withdrawal. The replacement
            // uses the stock 500 ms scheduler. Bound both edge ticks.
            let delta = received - PARTIAL as u64;
            let budget = u128::from(RATE) * (elapsed + Duration::from_secs(1)).as_micros();
            assert!(u128::from(delta) * 1_000_000 <= budget, "early delivery");
        }
        (received == payload.len() as u64).then_some(elapsed)
    });
    let finished = poll("all pieces verified", || {
        let view = app.task_view(task).expect("completion");
        view.record
            .completion()?
            .all_verified()
            .then_some(view.record)
    });
    assert_eq!(finished.control_version, version);
    assert_eq!(finished.selection, before.selection);
    assert_eq!(
        active_execution(&db.path().join("tasks.db"), task),
        writer[0]
    );
    let reader = app
        .open_reader(task, file(), WAIT)
        .expect("complete payload");
    let mut output = vec![0; payload.len()];
    assert_eq!(reader.read_at(0, &mut output, WAIT), Ok(ReadStatus::Ready));
    reader.cancel();
    assert_eq!(output, payload);
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(seed.finish(), bytes);
    tracker.quiet();
    eprintln!(
        "ITO_WAN phase=task_limit bytes={bytes} elapsed_us={}",
        elapsed.as_micros()
    );
    eprintln!("ITO_LINK task_limits=passed");
}
