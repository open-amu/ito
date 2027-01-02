//! Keep the network boundary observable. The observer withholds the last
//! piece until it has received bytes uploaded from the verified first piece.

use super::*;
use ito_profile::{
    Completion, PlaybackReader, ReadStatus, SharingGoal, SharingPolicy, UploadState,
};
use std::io::Write as _;

const BLOCK: usize = 16 << 10;
const BUFFER: usize = 4 << 20;

fn read(reader: &PlaybackReader, offset: usize, buffer: &mut [u8]) -> Duration {
    buffer.fill(0xaa);
    let start = Instant::now();
    let result = reader.read_at(offset as i64, buffer, WAIT);
    let elapsed = start.elapsed();
    assert_eq!(result, Ok(ReadStatus::Ready));
    let (blocks, tail) = buffer.as_chunks::<BLOCK>();
    assert!(tail.is_empty());
    for (i, block) in blocks.iter().enumerate() {
        let word = u32::try_from(offset / BLOCK + i).expect("block index");
        assert!(
            block
                .as_chunks::<4>()
                .0
                .iter()
                .all(|n| *n == word.to_le_bytes())
        );
    }
    elapsed
}

fn open(owner: &ProfileClient, task: TaskId) -> PlaybackReader {
    owner
        .open_reader(task, FileId::new(1).expect("file"), WAIT)
        .expect("managed reader")
}

fn partial(owner: &ProfileClient, task: TaskId, width: usize, uploaded: u64) {
    let deadline = Instant::now() + WAIT;
    loop {
        let view = owner.task_view(task).expect("transfer state");
        assert_eq!(view.record.completion(), Some(Completion::Incomplete));
        let sharing = view.status.sharing;
        if sharing.state == UploadState::Active
            && let Some(total) = sharing.totals
        {
            assert!(total.uploaded_bytes() <= uploaded && total.downloaded_bytes() <= width as u64);
            if total.uploaded_bytes() == uploaded && total.downloaded_bytes() == width as u64 {
                return;
            }
        }
        retry(deadline);
    }
}

fn transfer(owner: &ProfileClient, task: TaskId, width: usize) {
    let reader = open(owner, task);
    let mut frame = [0; BLOCK];
    sample("armed", Duration::ZERO);
    println!("started");
    std::io::stdout().flush().expect("release payload");
    let first = read(&reader, 0, &mut frame);
    read(&reader, width - BLOCK, &mut frame);
    read(&reader, BLOCK, &mut frame);
    partial(owner, task, width, 0);
    sample("played", first);
    partial(owner, task, width, BLOCK as u64);
    sample("uploaded", Duration::ZERO);
    read(&reader, 2 * width - BLOCK, &mut frame);
    reader.cancel();
    let deadline = Instant::now() + WAIT;
    loop {
        let view = owner.task_view(task).expect("completion");
        if view.record.completion().is_some_and(|c| c.all_verified())
            && let Some(total) = view.status.sharing.totals
            && total.downloaded_bytes() == (width * 2) as u64
        {
            assert_eq!(total.uploaded_bytes(), BLOCK as u64);
            break;
        }
        retry(deadline);
    }
    let complete = open(owner, task);
    let mut buffer = vec![0; BUFFER];
    for offset in (0..2 * width).step_by(BUFFER) {
        read(&complete, offset, &mut buffer);
    }
    complete.cancel();
    sample("complete", Duration::ZERO);
}

// Mutate only the private fixture after its complete recheck. A large
// piece must also reject data from a previously authenticated block.
fn damage(owner: &ProfileClient, task: TaskId, width: usize, path: &std::path::Path) {
    use ito_profile::{ProfileError, StoreFailure};
    use std::os::unix::fs::FileExt;
    owner.pause(task, None).expect("pause after playback");
    let end = Instant::now() + WAIT;
    while owner.task_view(task).expect("paused").status.activity != Activity::Idle {
        retry(end);
    }
    let reader = open(owner, task);
    if width > BUFFER {
        read(&reader, 0, &mut [0; BLOCK]);
    }
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("controlled payload");
    assert_eq!(
        file.metadata().expect("fixture length").len(),
        2 * width as u64
    );
    file.write_all_at(&[0xff], 0).expect("modify first byte");
    let mut output = [0xcc; 4];
    let result = reader.read_at(1, &mut output, WAIT);
    file.write_all_at(&[0], 0)
        .expect("restore fixture before final independent check");
    assert_eq!(
        result,
        Err(ProfileError::Storage(StoreFailure::PieceRecheckRequired {
            piece_index: 0
        }))
    );
    assert_eq!(output, [0xcc; 4]);
    reader.cancel();
    assert_eq!(
        owner
            .task_view(task)
            .expect("withdrawn")
            .record
            .completion(),
        None
    );
}

fn reopen(options: ProfileOptions, task: TaskId, width: usize, path: &std::path::Path) {
    let start = Instant::now();
    let profile = ManagedProfile::open(options).expect("reopen");
    let owner = client(&profile);
    let previous = owner
        .task_view(task)
        .expect("existing task")
        .record
        .control_version;
    let version = owner.recheck(task).expect("explicit recheck");
    assert_ne!(version, previous);
    loop {
        let view = owner.task_view(task).expect("rechecking without network");
        assert_eq!(view.record.control_version, version);
        if !view.record.recheck_requested
            && view.record.completion().is_some_and(|c| c.all_verified())
        {
            break;
        }
        retry(start + WAIT);
    }
    let elapsed = start.elapsed();
    let reader = open(&owner, task);
    read(&reader, width - BLOCK, &mut [0; 2 * BLOCK]);
    reader.cancel();
    damage(&owner, task, width, path);
    assert_eq!(profile.shutdown(WAIT), Ok(ShutdownState::Clean));
    sample("rechecked", elapsed);
}

pub(super) fn run(work: Workload) {
    let width: usize = input().parse().expect("piece bytes");
    assert!(width.is_power_of_two() && (BUFFER..=128 << 20).contains(&width));
    let db = tempfile::tempdir().expect("database");
    let payload = work.root.join("x");
    let options = ProfileOptions::new(db.path().join("state.db"), work.root).keys(work.keys);
    let profile = ManagedProfile::create(options.clone()).expect("create");
    let options = options.expected(profile.profile_id());
    let owner = client(&profile);
    let task = owner
        .add(
            HostTaskId::from_bytes([1; 16]),
            &work.torrent,
            AddOptions::default().sharing(SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS)),
        )
        .expect("add with sharing")
        .task;
    ready(&owner, &[task]);
    profile
        .configure_network(work.settings, Default::default())
        .expect("grant");
    transfer(&owner, task, width);
    assert_eq!(profile.shutdown(WAIT), Ok(ShutdownState::Clean));
    drop(owner);
    drop(profile);
    reopen(options, task, width, &payload);
}
