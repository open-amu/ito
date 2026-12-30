//! All 256 selected files need custody. Reading one of them must not
//! repeat the other 255 path walks on every 16 KiB piece.

#[path = "audits/pins.rs"]
mod pins;

use super::*;
use ito_runtime::Files;
use std::sync::atomic::Ordering::Relaxed;

const WINDOW: usize = 8 << 20;
const PIECES: usize = WINDOW / WIDTH;

fn retired() -> Trial {
    // The first file alternates 16 KiB of A and B. The last piece consists
    // of a single C from each of 255 further files, all genuinely selected.
    let mut meta = b"d4:infod5:filesld6:lengthi8388608e4:pathl3:000ee".to_vec();
    for index in 1..256 {
        meta.extend(format!("d6:lengthi1e4:pathl3:{index:03}ee").bytes());
    }
    meta.extend(b"e4:name1:x12:piece lengthi16384e6:pieces10260:");
    for _ in 0..PIECES / 2 {
        meta.extend(
            b"\x7d\xb6\x7b\xac\xee\xec\xb3\xa4\x20\xbf\x37\xa7\xbe\xca\x4a\x45\x18\x5f\x8f\x3c",
        );
        meta.extend(
            b"\x79\x99\x6f\xbf\x59\x0a\xad\x9d\xa7\xce\x2f\xe0\x48\x08\x23\x33\x19\x13\xb6\xf0",
        );
    }
    meta.extend(
        b"\xb7\xd3\xf7\x8c\x49\x31\x7c\x6c\xe7\x6e\xe8\xf4\xca\xa0\xb4\xab\xcc\x7e\x4f\xbaee",
    );
    let t = Trial::new(meta, 64);
    let ids = (1..=256).map(file).collect::<Vec<_>>();
    let task = t.confirm(&ids);
    for index in 0..PIECES {
        t.driver
            .submit_piece(&task, index as u32, vec![b"AB"[index % 2]; WIDTH])
            .expect("write first file");
        assert_eq!(t.settle().piece, PieceState::Idle);
    }
    repair::write(&t, PIECES as u32, &[b'C'; 255]);
    repair::retire(&t);
    t
}

#[test]
fn a_full_window_audits_the_group_at_delivery_without_scanning_every_file_for_each_piece() {
    let t = retired();
    let task = t.snapshot();
    let totals = t.db.totals();
    let root = pins::Counted::new(&t.root);
    let scheduler = &t.host.scheduler;
    let files = Files::per_task(&*t.host.store, t.host.history, &root, scheduler);
    let mut playback = files
        .playback(
            t.client.scope,
            task.execution().task,
            task.direct_playback().expect("completed selection"),
            PlaybackInput::<Libtorrent<WriteHandle>>::direct::<PieceHashes>(),
        )
        .expect("playback");
    let reader = playback.open(file(1)).expect("all files pinned");
    let before = root.calls.audits.load(Relaxed);
    let ticket = playback
        .seek(reader, 0, WINDOW as i64, deadline())
        .expect("8 MiB window");
    let mut output = vec![0xff; WINDOW];
    for index in 0..PIECES {
        let status = playback.poll_owned(ticket).expect("one piece");
        let checks = root.calls.audits.load(Relaxed) - before;
        if index + 1 < PIECES {
            assert!(matches!(status, OwnedRangeStatus::Waiting(_)));
            assert_eq!(checks, 1, "group audits after {} pieces", index + 1);
        } else {
            let OwnedRangeStatus::Ready(bytes) = status else {
                panic!("incomplete window");
            };
            assert_eq!(checks, 2, "one audit on entry and one before delivery");
            bytes
                .copy_to(&*t.host.store, &mut output)
                .expect("verified");
        }
    }
    assert_eq!(root.calls.reads.load(Relaxed), PIECES);
    let (pieces, tail) = output.as_chunks::<WIDTH>();
    assert!(tail.is_empty());
    assert_eq!(pieces.len(), PIECES);
    for (index, bytes) in pieces.iter().enumerate() {
        assert!(bytes.iter().all(|&byte| byte == b"AB"[index % 2]));
    }
    playback.close().expect("close pins");
    assert_eq!(scheduler.playback_bytes(), Ok(0));
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
    assert_eq!(t.snapshot(), task);
    assert_eq!(t.db.totals(), totals);
    t.driver.close().expect("join");
    t.root.close();
    t.host.close();
}
