//! A push can only follow a complete batch of dispersed payload writes.

use super::{LOCAL, Member, StoreFailure, Writeback, io};
use ito_ports::files::FileId;

fn selected() -> Writeback {
    Writeback::new(Member::Payload(FileId::new(7).expect("file")))
}

fn unexpected() -> io::Result<()> {
    panic!("unexpected writeback")
}

fn accumulate(batch: &mut Writeback, offsets: &[u64]) {
    for &offset in offsets {
        batch.written(offset, unexpected).expect("accumulate");
    }
}

#[test]
fn separated_offsets_trigger_once_on_the_fourth_write_and_reset_the_batch() {
    let mut batch = selected();
    let mut requests = 0;
    for offsets in [[LOCAL, 0, 8], [0, LOCAL, 8]] {
        accumulate(&mut batch, &offsets);
        batch
            .written(16, || {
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
        batch.written(0, || Err(io::ErrorKind::StorageFull.into())),
        Err(StoreFailure::OutcomeUnknown)
    );
}

#[test]
fn sequential_writes_request_nothing_until_the_first_span_crossing() {
    let mut batch = selected();
    for offset in (0..LOCAL).step_by(1 << 20) {
        batch.written(offset, unexpected).expect("local");
    }
    let mut called = false;
    batch
        .written(LOCAL, || {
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
        .written(0, || {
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
