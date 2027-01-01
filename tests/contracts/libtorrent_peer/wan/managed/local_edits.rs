//! The seed drops its listener on the first accept. Hold the first reply
//! until the same writer has published each edit on its active route.

use super::*;
use ito_profile::{ControlVersion, QueueMove, TaskEdit, TaskId};

fn connected(
    app: &ProfileClient,
    task: TaskId,
    version: ControlVersion,
    seed: &Peer,
    held: Instant,
) {
    poll("one peer under the current control version", || {
        assert!(
            held.elapsed() < WAIT,
            "active route lost during a local edit"
        );
        let view = app.task_view(task).expect("active download");
        assert_eq!(view.record.control_version, version);
        assert!(!view.record.recheck_requested);
        if view.status.activity != Activity::Transferring
            || view.status.network?.settings() != network()
        {
            return None;
        }
        let peers = app.connected_peers(task).expect("current network action");
        assert!(peers.len() <= 1);
        let peer = peers.first()?;
        assert!(peer.address.is_ipv4() && peer.address.port() == seed.port());
        assert_eq!(peer.progress_ppm, 1_000_000);
        Some(())
    });
    assert_eq!(seed.bytes(), 0);
}

#[test]
fn isolated_wan_managed_local_edits_keep_the_original_socket() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let _slot = slots::Slot::acquire();
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let host = ManagedProfile::create(options(&db, &root)).expect("profile");
    let app = client(&host);
    // Moving before this paused task changes the queue without changing
    // the number of network participants.
    let anchor = Torrent::parse(
        b"d4:infod6:lengthi1e4:name1:y12:piece lengthi16384e6:pieces20:xxxxxxxxxxxxxxxxxxxxee",
    )
    .expect("other file");
    let other = app
        .add(
            HostTaskId::from_bytes([9; 16]),
            &anchor,
            AddOptions::default().paused(),
        )
        .expect("queue anchor");
    let tracker = Tracker::new();
    let selected = select(&app, &tracker);
    ready(&app, selected);
    let task = selected.task;
    let choice = app.task_view(task).expect("selection").record.selection;
    let (release, requested, seed) = Peer::topic_seed(*peer::HASH);
    // Drop the sender before joining the peer on an assertion failure.
    let gate = release;
    host.configure_network(network(), Default::default())
        .expect("first route");
    let announced = tracker.start_long(&seed, 1800);
    requested.recv_timeout(WAIT).expect("first block request");
    let held = Instant::now();
    assert_eq!(seed.peer_id(), Some(announced));
    let mut version = selected.control_version;
    connected(&app, task, version, &seed, held);
    let rates = network().limits().expect("finite allocation");
    let writer = limits::owner(&db, rates);
    for edit in [
        TaskEdit::Queue(QueueMove::Before(other.task)),
        TaskEdit::Prefer(vec![file()]),
        TaskEdit::Prefer(Vec::new()),
        TaskEdit::Queue(QueueMove::Back),
    ] {
        let next = app
            .configure_task(task, edit.clone(), Some(version))
            .expect("local edit");
        assert_eq!(next.get(), version.get() + 1);
        assert_eq!(app.configure_task(task, edit, Some(next)), Ok(next));
        version = next;
        connected(&app, task, version, &seed, held);
        assert_eq!(limits::owner(&db, rates), writer);
        assert_eq!(
            app.task_view(task).expect("same choice").record.selection,
            choice
        );
        tracker.quiet();
    }
    gate.send(()).expect("release the original request");
    poll("complete on the original socket", || {
        let view = app.task_view(task).expect("completion");
        assert_eq!(view.record.control_version, version);
        assert_eq!(view.record.selection, choice);
        view.record.completion()?.all_verified().then_some(())
    });
    assert_eq!(
        active_execution(&db.path().join("tasks.db"), task),
        writer[0]
    );
    let payload = peer::payload();
    let reader = app.open_reader(task, file(), WAIT).expect("verified file");
    let mut output = vec![0; payload.len()];
    assert_eq!(reader.read_at(0, &mut output, WAIT), Ok(ReadStatus::Ready));
    reader.cancel();
    assert_eq!(output, payload);
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(seed.finish(), payload.len());
    tracker.quiet();
    eprintln!("ITO_LINK local_edits=passed");
}
