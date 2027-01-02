//! A writerless read must cover the entire original piece. Even an intact
//! prefix cannot escape before the end of an adjacent file is checked.

#[path = "direct/audits.rs"]
mod audits;
#[path = "direct/budget.rs"]
mod budget;
#[path = "direct/custody.rs"]
mod custody;
#[path = "direct/layers.rs"]
mod layers;
#[path = "direct/repair.rs"]
mod repair;
#[path = "direct/stream.rs"]
mod stream;

use super::*;
use ito_contracts::Totals;
use ito_domain::ByteRange;
use ito_libtorrent::sources::PieceHashes;
use ito_ports::{checkpoint::CheckpointStore, files::FileRoot, playback::PlaybackStore};
use ito_runtime::{
    WorkerError,
    playback::{OwnedRangeStatus, PlaybackInput, RangeStatus},
    scheduler::Capacity,
};
use std::fs;

const WIDTH: usize = 16384;

struct Damage {
    member: Option<FileId>,
    byte: usize,
    piece: u32,
    reader: FileId,
    offset: i64,
    expected: &'static [u8],
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(20)
}

fn direct<'a>(
    t: &'a Trial,
    task: &Task,
) -> ito_runtime::Playback<'a, ito_sqlite::SqliteStore, Root, Libtorrent<WriteHandle>> {
    let key = task.direct_playback().expect("complete inherited choice");
    t.host
        .files(&t.root)
        .playback(
            t.client.scope,
            task.execution().task,
            key,
            PlaybackInput::<Libtorrent<WriteHandle>>::direct::<PieceHashes>(),
        )
        .expect("reader group")
}

fn check(t: &Trial, damage: &Damage, good: bool) {
    let task = t.snapshot();
    let key = task.direct_playback().expect("complete inherited choice");
    let scope = t.client.scope;
    let id = task.execution().task;
    let files = t.host.files(&t.root);
    let mut old = files
        .playback(scope, id, key, &t.driver)
        .expect("writer path");
    assert_eq!(old.open(damage.reader), Err(StoreFailure::StalePlan.into()));
    old.close().expect("no grant");
    let mut playback = direct(t, &task);
    let grant = t
        .host
        .store
        .playback_grant(scope, id, key, damage.reader)
        .expect("grant");
    let reader = playback.open(damage.reader).expect("read without a writer");
    let (_, base, _) = t.host.store.direct_files(scope, grant).expect("group");
    assert_eq!(t.root.write_handle(&base).err(), Some(StoreFailure::Busy));
    let totals = t.db.totals();
    let sought = damage.expected.len() as i64;
    let abandoned = playback
        .seek(reader, damage.offset, sought, deadline())
        .expect("cancelled");
    playback.cancel(abandoned).expect("cancel");
    assert_eq!(
        playback.poll(abandoned),
        Err(StoreFailure::StalePlan.into())
    );
    let ticket = playback
        .seek(reader, damage.offset, sought, deadline())
        .expect("prefix");
    // Piece one cases straddle a seam. The first turn can verify only
    // the preceding byte. It cannot offer that good byte to the caller.
    if damage.piece == 1 {
        let end = damage.offset as u64 + 2;
        let gap = ByteRange::new(end - 1, end).expect("second byte");
        assert_eq!(playback.poll(ticket), Ok(RangeStatus::Waiting(gap)));
    }
    if good {
        assert_eq!(
            playback.poll(ticket),
            Ok(RangeStatus::Ready(damage.expected))
        );
        assert_eq!(
            playback.poll(ticket),
            Ok(RangeStatus::Ready(damage.expected))
        );
        let Ok(OwnedRangeStatus::Ready(buffer)) = playback.poll_owned(ticket) else {
            panic!("complete window");
        };
        let mut output = vec![0xff; damage.expected.len()];
        buffer
            .copy_to(&*t.host.store, &mut output)
            .expect("deliver");
        assert_eq!(output, damage.expected);
        assert_eq!(playback.poll(ticket), Err(StoreFailure::StalePlan.into()));
        assert_eq!(t.snapshot(), task);
        assert_eq!(t.db.totals(), totals);
    } else {
        let piece_index = damage.piece;
        let error = StoreFailure::PieceRecheckRequired { piece_index };
        assert_eq!(playback.poll(ticket), Err(error.into()));
        assert_eq!(playback.poll(ticket), Err(StoreFailure::StalePlan.into()));
        assert_eq!(
            playback.open(damage.reader),
            Err(StoreFailure::StalePlan.into())
        );
        assert_eq!(
            t.host.store.invalidate_completion(
                scope,
                grant,
                ito_ports::store::CommitPlan::invalidate_completion(&task, piece_index)
                    .expect("original proposal")
            ),
            Err(StoreFailure::StalePlan)
        );
        assert_eq!(
            t.snapshot(),
            task.invalidate_completion().expect("one withdrawal")
        );
        assert_eq!(
            t.db.totals(),
            Totals {
                events: totals.events + 1,
                ..totals
            }
        );
    }
    playback.close().expect("release");
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
    assert_eq!(t.host.scheduler.usage(), Ok(Capacity::default()));
    t.root.drain(&base).expect("all guards gone").close();
}

fn exercise(metadata: Vec<u8>, ids: &[FileId], pieces: [Vec<u8>; 2], damage: Damage) {
    let t = Trial::new(metadata, 64);
    let task = t.confirm(ids);
    let (selection, base, payloads) = t.host.store.group(t.host.history, &task).expect("choice");
    assert_eq!(selection.files(), ids);
    assert_eq!(payloads.len(), ids.len());
    let path = t.dir.path().join(base.name());
    let member = match damage.member {
        Some(id) => {
            let file = payloads
                .iter()
                .find(|file| file.file_id == id)
                .expect("selected");
            path.join(&file.artifact.target.path)
        }
        None => path.join("edge"),
    };
    for (index, data) in pieces.iter().enumerate() {
        repair::write(&t, index as u32, data);
    }
    repair::retire(&t);
    check(&t, &damage, true);
    let original = fs::read(&member).expect("written member");
    let mut changed = original.clone();
    changed[damage.byte] ^= 1;
    fs::write(&member, &changed).expect("damage one byte outside the requested range");
    check(&t, &damage, false);
    assert_eq!(fs::read(&member).expect("still damaged"), changed);
    let t = repair::replace(t, damage.piece, &pieces[damage.piece as usize]);
    assert_eq!(fs::read(&member).expect("repaired in place"), original);
    check(&t, &damage, true);
    t.driver.close().expect("join");
    t.root.close();
    t.host.close();
}

fn v1(damage: Damage) {
    exercise(
        pieces::metadata(),
        &[file(1), file(2)],
        [pieces::first(), b"aaatail".to_vec()],
        damage,
    );
}

#[test]
fn a_v1_reader_verifies_the_selected_neighbor_after_writer_retirement() {
    // File one is exactly "XYZ". The rest of its piece belongs to file two.
    v1(Damage {
        member: Some(file(2)),
        byte: WIDTH - 4,
        piece: 0,
        reader: file(1),
        offset: 0,
        expected: b"XYZ",
    });
}

#[test]
fn damage_in_an_unselected_tail_withholds_the_good_v1_prefix_until_repair() {
    // File two ends in "aaa". File three's "tail" is stored at the
    // absolute offset in the boundary file, after the three selected bytes.
    v1(Damage {
        member: None,
        byte: WIDTH + 6,
        piece: 1,
        reader: file(2),
        offset: (WIDTH - 4) as i64,
        expected: b"aa",
    });
}
