//! Taking a running checkpoint advances pending disk work and validates every
//! pinned file without changing the user's pause, picker or playback state.

use super::*;

pub(super) fn capture_running(t: &Trial, selection: &Selection) -> Capture {
    wait(|| {
        match t
            .driver
            .capture_running(t.host.history, t.binding, selection)
        {
            Err(StoreFailure::Busy) => None,
            result => Some(result.expect("capture running picker")),
        }
    })
}

#[test]
fn a_live_sample_services_disk_work_without_pausing_or_consuming_a_reader() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    let history = t.host.history;
    let binding = t.binding;
    assert_eq!(
        t.driver.capture_running(history, binding, &choice),
        Err(StoreFailure::Unauthorized)
    );
    let task = t.accept(2, choice.clone());
    let empty = capture_running(&t, &choice);
    assert_eq!(empty.verified, [false, false]);
    assert_eq!(&empty.format, t.driver.format());
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("piece");
    // Do not pump separately. A checkpoint retry must allow the native hash
    // and disk completion to settle even if no other host job is scheduled.
    let first = capture_running(&t, &choice);
    assert_eq!(first.verified, [true, false]);
    assert_eq!(first.downloaded_bytes, 0);
    assert!(!first.needs_recheck);
    let read = PieceRequest {
        file: choice.files()[0],
        binding,
        selection: choice.key(),
        range: None,
        read_id: ReadId::new(1).expect("first request"),
        index: 0,
    };
    t.driver.request_piece(read, 0).expect("active reader");
    assert_eq!(capture_running(&t, &choice), first);
    assert_eq!(
        wait(|| t.driver.poll_piece(read).expect("piece")),
        pieces::first()
    );
    t.driver
        .submit_piece(&task, 1, b"aaatail".to_vec())
        .expect("tail");
    let full = capture_running(&t, &choice);
    assert_eq!(full.verified, [true, true]);
    assert_eq!(capture_running(&t, &choice), full);
    assert_eq!(t.snapshot(), task);
    assert!(!t.settle().paused);
    reselection::pause(&t, 3);
    assert_eq!(
        t.driver.capture_running(history, binding, &choice),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(capture(&t, &choice, true), full);
    t.driver.close().expect("close");
}

#[cfg(windows)]
#[test]
fn a_sparse_prefix_matching_the_piece_hash_still_waits_for_verification_before_playback() {
    use ito_domain::ByteRange;
    use ito_runtime::playback::RangeStatus;
    use std::os::windows::fs::MetadataExt;

    const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x200;
    // The first SHA-1 covers 1 MiB of zeros and the second covers "x".
    // Reading a hole would return exactly the bytes expected by the first hash.
    let mut metadata =
        b"d4:infod6:lengthi1048577e4:name1:x12:piece lengthi1048576e6:pieces40:".to_vec();
    metadata.extend([
        59, 113, 244, 63, 243, 15, 75, 21, 181, 205, 133, 221, 158, 149, 235, 199, 232, 78, 181,
        163,
    ]);
    metadata.extend([
        17, 246, 173, 142, 197, 42, 41, 132, 171, 170, 253, 124, 59, 81, 101, 3, 120, 92, 32, 114,
    ]);
    metadata.extend(b"ee");
    let t = Trial::new(metadata, 64);
    let choice = t.choose(&[file(1)]);
    let task = t.accept(2, choice.clone());
    t.driver.submit_piece(&task, 1, vec![b'x']).expect("tail");
    assert_eq!(capture_running(&t, &choice).verified, [false, true]);
    let (payload, _) = paths(&t);
    let attributes = fs::metadata(&payload).expect("payload").file_attributes();
    assert_ne!(attributes & FILE_ATTRIBUTE_SPARSE_FILE, 0);
    let contents = fs::read(payload).expect("managed file");
    let (prefix, tail) = contents.split_at(1 << 20);
    assert_eq!(tail, b"x");
    assert!(prefix.iter().all(|&byte| byte == 0));

    let task_id = task.execution().task;
    let mut playback = t
        .host
        .files(&t.root)
        .playback(t.client.scope, task_id, choice.key(), &t.driver)
        .expect("playback");
    let reader = playback.open(file(1)).expect("reader");
    let deadline = Instant::now() + Duration::from_secs(20);
    let head = playback.seek(reader, 0, 17, deadline).expect("prefix");
    let gap = ByteRange::new(0, 17).expect("missing prefix");
    assert_eq!(playback.poll(head), Ok(RangeStatus::Waiting(gap)));
    assert_eq!(capture_running(&t, &choice).verified, [false, true]);
    assert_eq!(t.driver.have(t.binding, 0), Ok(false));
    assert_eq!(playback.poll(head), Ok(RangeStatus::Waiting(gap)));

    // Explicit submission changes coverage even though no byte value changes.
    t.driver
        .submit_piece(&task, 0, vec![0; 1 << 20])
        .expect("prefix");
    assert_eq!(capture_running(&t, &choice).verified, [true, true]);
    wait(|| match playback.poll(head).expect("same ticket") {
        RangeStatus::Waiting(_) => None,
        RangeStatus::TimedOut(_) => panic!("verified prefix still missing"),
        RangeStatus::Ready(bytes) => {
            assert_eq!(bytes, &[0; 17]);
            Some(())
        }
    });
    playback.close().expect("release reader");
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
    assert_eq!(t.snapshot(), task);
    t.driver.close().expect("close");
}

#[test]
fn a_running_flush_reaudits_the_base_and_selected_files_without_losing_the_session() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    let task = t.accept(2, choice.clone());
    let (payload, edge) = paths(&t);
    let alias = t.dir.path().join("alias");
    for target in [edge.with_file_name("checkpoint"), edge, payload] {
        fs::hard_link(target, &alias).expect("foreign alias");
        assert_eq!(
            t.driver.capture_running(t.host.history, t.binding, &choice),
            Err(StoreFailure::Unauthorized)
        );
        fs::remove_file(&alias).expect("remove alias");
        assert_eq!(capture_running(&t, &choice).verified, [false, false]);
    }
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("still running");
    assert_eq!(capture_running(&t, &choice).verified, [true, false]);
    t.driver.close().expect("close");
}

#[test]
fn a_queued_choice_needs_readback_and_can_seal_its_first_checkpoint_immediately() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let dir = ManagedDir::new().expect("private directory");
    let root = Root::register(dir.path(), host.history.profile).expect("root");
    let (info, _) =
        ito_libtorrent::sources::Metainfo::extract(&pieces::metadata()).expect("fixture");
    let files = host.files(&root);
    let first = files
        .create_with_metainfo(client.create(1, 2, 3), &targets(), info.metainfo_bytes())
        .expect("claim");
    let input =
        SelectionInput::before_dispatch(&info, ManifestId::new(71).expect("manifest"), &[file(2)])
            .expect("native layout");
    let key = input.choice().key();
    let select = Request {
        scope: client.scope,
        window: client.window,
        command: Command::Select(Select {
            task: first.task,
            expected: first.control_version,
            request: RequestId::new(2).expect("request"),
        }),
    };
    files.select(select, input).expect("queued");
    let snapshot = || host.snapshot(client.scope, first.task);
    let driver = register(&host, &snapshot(), info.metainfo_bytes().bytes(), 64);
    let (binding, _) = dispatch(&host, &driver, &root, client, first.task);
    let controls = host.controls(&driver);
    assert_eq!(snapshot().confirmed_selection(), None);
    assert_eq!(
        controls.drive_selection(binding, &root),
        Ok(Progress::Uncertain)
    );
    assert_eq!(snapshot().checkpoint_serial(), None);
    wait(|| {
        let progress = controls.drive_selection(binding, &root).expect("inspect");
        (progress != Progress::Uncertain).then(|| assert_eq!(progress, Progress::Applied))
    });
    assert_eq!(snapshot().confirmed_selection(), Some(key));
    let saved = host
        .checkpoints(&driver)
        .periodic(binding)
        .expect("capture");
    assert!(matches!(saved, ito_runtime::Periodic::Captured(_)));
    assert_eq!(snapshot().checkpoint_serial().expect("first seal").get(), 1);
    driver.close().expect("drain");
    root.close();
    host.close();
}
