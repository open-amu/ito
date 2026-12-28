//! A push can only follow a complete batch of dispersed payload writes.

use super::{LOCAL, Member, SMALL, Writeback, io};
use ito_ports::{files::FileId, store::StoreFailure};

fn selected() -> Writeback {
    Writeback::new(Member::Payload(FileId::new(7).expect("file")))
}

fn unexpected() -> io::Result<()> {
    panic!("unexpected writeback")
}

fn accumulate(batch: &mut Writeback, offsets: &[u64]) {
    for &offset in offsets {
        batch
            .written(offset, 1 << 20, unexpected)
            .expect("accumulate");
    }
}

#[test]
fn separated_offsets_trigger_once_on_the_fourth_write_and_reset_the_batch() {
    let mut batch = selected();
    let mut requests = 0;
    for offsets in [[LOCAL, 0, 8], [0, LOCAL, 8]] {
        accumulate(&mut batch, &offsets);
        batch
            .written(16, 1 << 20, || {
                requests += 1;
                Ok(())
            })
            .expect("push");
    }
    assert_eq!(requests, 2);
}

#[test]
fn a_local_working_set_can_wrap_without_pushing_until_a_distant_write_arrives() {
    let mut batch = selected();
    for _ in 0..256 {
        accumulate(&mut batch, &[LOCAL, 1]);
    }
    assert_eq!(
        batch.written(0, 1 << 20, || Err(io::ErrorKind::StorageFull.into())),
        Err(StoreFailure::OutputFull)
    );
}

#[test]
fn sequential_writes_request_nothing_until_the_first_span_crossing() {
    let mut batch = selected();
    for offset in (0..LOCAL).step_by(1 << 20) {
        batch.written(offset, 1 << 20, unexpected).expect("local");
    }
    let mut called = false;
    batch
        .written(LOCAL, 1 << 20, || {
            called = true;
            Ok(())
        })
        .expect("first crossing");
    assert!(called);
    accumulate(&mut batch, &[0, LOCAL, 0]);
}

#[test]
fn an_explicit_sync_resets_both_spread_and_pending_writes() {
    let mut batch = selected();
    accumulate(&mut batch, &[0, LOCAL, 0]);
    batch.synced();
    accumulate(&mut batch, &[LOCAL, LOCAL, LOCAL, LOCAL]);
    batch.synced();
    accumulate(&mut batch, &[0, LOCAL, 0]);
}

#[test]
fn base_files_and_unsupported_pins_stay_disabled_across_fences() {
    let mut unavailable = selected();
    accumulate(&mut unavailable, &[LOCAL, 1, 0]);
    let mut attempted = false;
    unavailable
        .written(0, 1 << 20, || {
            attempted = true;
            Err(io::ErrorKind::Unsupported.into())
        })
        .expect("keep normal buffered writes");
    assert!(attempted);
    for mut batch in [Writeback::new(Member::Base(0)), unavailable] {
        batch.synced();
        accumulate(&mut batch, &[0, LOCAL, 0, LOCAL, 0]);
    }
}

#[test]
fn only_batches_of_small_scattered_writes_can_push_on_the_third_write() {
    let mut batch = selected();
    for large in 0..3 {
        for (index, offset) in [0, LOCAL, 1].into_iter().enumerate() {
            let size = if index == large { SMALL + 1 } else { SMALL };
            batch.written(offset, size, unexpected).expect("mixed");
        }
        let mut pushed = false;
        batch
            .written(LOCAL, SMALL, || {
                pushed = true;
                Ok(())
            })
            .expect("fourth");
        assert!(pushed);
    }
    for offset in [LOCAL, 1, 2] {
        batch.written(offset, SMALL, unexpected).expect("local");
    }
    batch.synced();
    batch.written(0, 1, unexpected).expect("first");
    batch.written(LOCAL, SMALL, unexpected).expect("second");
    assert_eq!(
        batch.written(0, SMALL, || Err(io::ErrorKind::StorageFull.into())),
        Err(StoreFailure::OutputFull)
    );
}

#[test]
fn interleaved_pins_do_not_share_pending_batches() {
    let mut first = selected();
    let mut second = selected();
    accumulate(&mut first, &[0, LOCAL, 0]);
    accumulate(&mut second, &[0, LOCAL, 0]);
    first.synced();
    let mut requests = 0;
    second
        .written(LOCAL, 1 << 20, || {
            requests += 1;
            Ok(())
        })
        .expect("independent push");
    assert_eq!(requests, 1);
    accumulate(&mut first, &[LOCAL, 0, LOCAL]);
}
