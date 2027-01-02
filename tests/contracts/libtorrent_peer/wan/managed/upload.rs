//! The same verified prefix serves one request before the goal and rejects
//! that exact request on a fresh, independently confirmed connection.

use super::*;
use ito_profile::{Completion, SharingCondition, SharingGoal, SharingPolicy, UploadState};
use std::{
    io::{ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
};

const GOAL: SharingCondition = SharingCondition::UploadedBytes(peer::PIECE_BYTES as u64);

fn policy() -> SharingPolicy {
    SharingPolicy::DuringDownload(SharingGoal::any(&[GOAL]).expect("byte goal"))
}

#[test]
fn isolated_wan_managed_upload_stops_at_its_byte_goal_and_rejects_after_reopen() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let _slot = slots::Slot::acquire();
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let options = options(&db, &root);
    let first = ManagedProfile::create(options.clone()).expect("create");
    let tracker = Tracker::new();
    let (accepted, source) = prefix(&first, &tracker);
    let options = options.expected(first.profile_id());
    assert_eq!(first.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(source.finish(), PARTIAL);

    for reached in [false, true] {
        let profile = ManagedProfile::open(options.clone()).expect("reopen");
        let app = client(&profile);
        ready(&app, accepted);
        tracker.quiet();
        assert_eq!(
            app.configure_task(
                accepted.task,
                ito_profile::TaskEdit::Sharing(policy()),
                Some(accepted.control_version)
            ),
            Ok(accepted.control_version)
        );
        profile
            .configure_network(network(), Default::default())
            .expect("network confirmed");
        let mut socket = connect(&tracker);
        let expected = if reached {
            UploadState::Reached(GOAL)
        } else {
            UploadState::Active
        };
        observe(&app, accepted, expected);
        let reply = request(&mut socket);
        if reached {
            // A choked request would not prove the disk rejected the data.
            assert_eq!(reply[0], 16, "a reached goal must reject the block");
            assert_eq!(&reply[1..], &request_fields());
        } else {
            assert_eq!(reply[0], 7, "no piece before the byte goal");
            assert_eq!(&reply[1..9], &[0; 8]);
            assert_eq!(&reply[9..], &peer::payload()[..peer::PIECE_BYTES]);
            // The physical revocation fences the old socket independently
            // of the displayed stop reason. No shutdown or pause yet.
            assert_eq!(socket.read(&mut [0]).expect("withdrawal"), 0);
        }
        observe(&app, accepted, UploadState::Reached(GOAL));
        assert_eq!(profile.shutdown(WAIT), Ok(ShutdownState::Clean));
    }
    complete(options, accepted, &tracker);
    eprintln!("ITO_LINK managed_upload=passed");
}

fn prefix(profile: &ManagedProfile, tracker: &Tracker) -> (AddReceipt, Peer) {
    let app = client(profile);
    let url = tracker.url();
    let mut bytes = format!("d8:announce{}:{url}", url.len()).into_bytes();
    bytes.extend_from_slice(&peer::metainfo()[1..]);
    let task = app
        .add(
            HostTaskId::from_bytes([17; 16]),
            &Torrent::parse(&bytes).expect("fixture"),
            AddOptions::default().sharing(policy()),
        )
        .expect("set upload policy at addition");
    ready(&app, task);
    let source = Peer::partial();
    profile
        .configure_network(network(), Default::default())
        .expect("grant");
    let announced = tracker.answer(&source);
    let reader = app.open_reader(task.task, file(), WAIT).expect("prefix");
    let mut data = vec![0; PARTIAL];
    assert_eq!(reader.read_at(0, &mut data, WAIT), Ok(ReadStatus::Ready));
    assert_eq!(&data, &peer::payload()[..PARTIAL]);
    assert_eq!(source.peer_id(), Some(announced));
    reader.cancel();
    (task, source)
}

fn observe(app: &ProfileClient, task: AddReceipt, expected: UploadState) {
    let started = Instant::now();
    poll("policy on a partial selection", || {
        assert!(started.elapsed() < WAIT, "missing {expected:?}");
        let view = app.task_view(task.task).expect("view");
        assert_eq!(view.record.control_version, task.control_version);
        let sharing = view.status.sharing;
        assert_eq!(sharing.policy(), policy());
        if view.status.activity != Activity::Transferring || sharing.state != expected {
            return None;
        }
        assert_eq!(view.record.completion(), Some(Completion::Incomplete));
        let totals = sharing.totals.expect("qualified totals");
        let sent = if expected == UploadState::Active {
            0
        } else {
            peer::PIECE_BYTES as u64
        };
        assert_eq!(totals.uploaded_bytes(), sent);
        assert_eq!(totals.downloaded_bytes(), PARTIAL as u64);
        assert_eq!(totals.ratio(), Some((sent, PARTIAL as u64)));
        Some(())
    });
}

fn connect(tracker: &Tracker) -> TcpStream {
    let listener = TcpListener::bind(("11.0.0.1", 0)).expect("isolated receiver");
    listener.set_nonblocking(true).expect("bounded accept");
    let announced = tracker.answer_port(listener.local_addr().expect("port").port());
    let mut socket = poll("managed sender", || match listener.accept() {
        Ok((socket, _)) => Some(socket),
        Err(error) if error.kind() == ErrorKind::WouldBlock => None,
        Err(_) => panic!("accept"),
    });
    socket.set_nonblocking(false).expect("blocking frames");
    socket.set_read_timeout(Some(WAIT)).expect("read budget");
    socket.set_write_timeout(Some(WAIT)).expect("write budget");
    let mut handshake = [0; 68];
    socket
        .read_exact(&mut handshake)
        .expect("outbound handshake");
    assert_eq!(&handshake[..20], b"\x13BitTorrent protocol");
    assert_eq!(&handshake[28..48], peer::HASH);
    assert_eq!(&handshake[48..], &announced);
    assert_ne!(
        handshake[27] & 4,
        0,
        "BEP 6 required for explicit rejection"
    );
    handshake[20..28].fill(0);
    handshake[27] = 4;
    handshake[48..].copy_from_slice(b"-ITEST0-mnopqrstuvwx");
    socket.write_all(&handshake).expect("receiver handshake");
    socket.write_all(&[0, 0, 0, 1, 15]).expect("have none");
    socket
}

fn request_fields() -> [u8; 12] {
    let mut coordinates = [0; 12];
    coordinates[8..].copy_from_slice(&(peer::PIECE_BYTES as u32).to_be_bytes());
    coordinates
}

fn request(socket: &mut TcpStream) -> Vec<u8> {
    socket.write_all(&[0, 0, 0, 1, 2]).expect("interested");
    let mut requests = 0;
    let mut prefix = false;
    for _ in 0..32 {
        let mut length = [0; 4];
        socket.read_exact(&mut length).expect("frame");
        let length = u32::from_be_bytes(length) as usize;
        assert!((1..=peer::PIECE_BYTES + 9).contains(&length));
        let mut body = vec![0; length];
        socket.read_exact(&mut body).expect("whole frame");
        match body[0] {
            5 => {
                assert!(!prefix && requests == 0);
                assert_eq!(&body[1..], &[0xf0, 0]);
                prefix = true;
            }
            1 => {
                assert_eq!(body, [1], "unchoke");
                assert!(prefix, "need the same unchoked prefix");
                // libtorrent can unchoke proactively at handshake and
                // again in incoming_interested. Both refer to one request.
                if requests == 1 {
                    continue;
                }
                socket.write_all(&[0, 0, 0, 13, 6]).expect("request");
                socket.write_all(&request_fields()).expect("first block");
                requests += 1;
            }
            7 | 16 => {
                assert_eq!(requests, 1, "one request per connection");
                return body;
            }
            0 => panic!("unexpected choke"),
            _ => {}
        }
    }
    panic!("no block response");
}

// A different goal can start the sender again. Hold the source until
// the real writer has opened the gate for this exact selection.
fn complete(options: ProfileOptions, accepted: AddReceipt, tracker: &Tracker) {
    let profile = ManagedProfile::open(options).expect("final open");
    let app = client(&profile);
    let task = accepted.task;
    ready(&app, accepted);
    let term = SharingCondition::WantedComplete;
    let finish = SharingPolicy::DuringDownload(SharingGoal::any(&[term]).expect("completion"));
    let version = app
        .configure_task(
            task,
            ito_profile::TaskEdit::Sharing(finish.clone()),
            Some(accepted.control_version),
        )
        .expect("new goal");
    assert_ne!(version, accepted.control_version);
    let seed = Peer::seed();
    profile
        .configure_network(network(), Default::default())
        .expect("allow last download");
    let observe = |expected| {
        poll("managed upload and completion", || {
            let view = app.task_view(task).expect("observed");
            assert_eq!(view.record.control_version, version);
            assert_eq!(view.status.sharing.policy(), finish);
            (view.status.sharing.state == expected).then_some(view)
        })
    };
    let before = observe(UploadState::Active);
    assert_eq!(before.record.completion(), Some(Completion::Incomplete));
    assert_eq!(seed.bytes(), 0);
    let announced = tracker.answer(&seed);
    let after = observe(UploadState::Reached(term));
    assert!(after.record.completion().expect("complete").all_verified());
    let expected = peer::payload();
    let totals = after.status.sharing.totals.expect("totals");
    assert_eq!(totals.downloaded_bytes(), expected.len() as u64);
    assert_eq!(totals.uploaded_bytes(), peer::PIECE_BYTES as u64);
    let reader = app
        .open_reader(task, file(), WAIT)
        .expect("read completed file");
    let mut bytes = vec![0; expected.len()];
    assert_eq!(reader.read_at(0, &mut bytes, WAIT), Ok(ReadStatus::Ready));
    assert_eq!(bytes, expected);
    reader.cancel();
    assert_eq!(seed.peer_id(), Some(announced));
    assert_eq!(profile.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(seed.finish(), expected.len() - PARTIAL);
}
