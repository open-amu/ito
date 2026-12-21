//! Retention must survive corrupted newest rows and rolled back writes.

use super::*;

#[test]
fn a_bad_newest_digest_cannot_evict_the_last_usable_row_or_roll_back_the_sequence() {
    let f = Fixture::new();
    assert!(matches!(f.load(), Err(StoreError::StalePlan)));
    f.save(1).expect("first");
    f.save(2).expect("second");
    assert_eq!(f.load().expect("latest"), f.snapshot(2));
    assert!(matches!(f.save(2), Err(StoreError::StalePlan)));
    assert!(matches!(f.save(4), Err(StoreError::StalePlan)));
    f.db.execute(
        "UPDATE checkpoints SET digest=zeroblob(32) WHERE serial=2",
        [],
    )
    .expect("damage");
    assert_eq!(f.load().expect("fallback"), f.snapshot(1));
    f.save(3).expect("retain good predecessor");
    assert_eq!(f.count(), 2);
    assert_eq!(f.load().expect("latest"), f.snapshot(3));
    f.db.execute("UPDATE checkpoints SET verified=x'00' WHERE serial=3", [])
        .expect("damage");
    assert_eq!(f.load().expect("original predecessor"), f.snapshot(1));
    f.db.execute("UPDATE checkpoints SET counters=zeroblob(49)", [])
        .expect("damage counters");
    assert!(matches!(f.load(), Err(StoreError::Corrupt)));
}

#[test]
fn every_scope_coordinate_including_physical_group_and_layout_is_checked_on_load() {
    let mut f = Fixture::new();
    f.save(1).expect("capture");
    let stale = |f: &Fixture| assert!(matches!(f.load(), Err(StoreError::StalePlan)));
    f.history.profile = ProfileId::new(13).expect("other");
    stale(&f);
    f.history.profile = ProfileId::new(12).expect("original");
    f.history.epoch = StoreEpoch::new(2).expect("other");
    stale(&f);
    f.history.epoch = StoreEpoch::new(1).expect("original");
    f.download.source = SourceId::new(12).expect("other");
    stale(&f);
    f.download.source = SourceId::new(9).expect("original");
    f.choice = selection(9);
    stale(&f);
    f.choice = selection(8);
    f.base.artifacts[0].identity = token(100);
    stale(&f);
    f.base.artifacts[0].identity = token(12);
    assert_eq!(f.load().expect("original"), f.snapshot(1));
    f.payloads[0] = Payload::new(f.choice.files()[0], token(100));
    stale(&f);
}

#[test]
fn rollback_restores_both_original_slots_and_only_a_confirmed_selection_can_advance() {
    let f = Fixture::new();
    f.save(1).expect("first");
    f.save(2).expect("second");
    let transaction = f.db.unchecked_transaction().expect("begin");
    f.save(3).expect("stage replacement");
    assert_eq!(f.count(), 2);
    transaction.rollback().expect("rollback");
    assert_eq!(f.load().expect("unchanged"), f.snapshot(2));
    f.db.execute("UPDATE selection_heads SET pending_version=2", [])
        .expect("pending");
    assert!(f.save(3).is_err());
    assert_eq!(f.count(), 2);
    f.db.execute("UPDATE checkpoints SET needs_recheck=1 WHERE serial=2", [])
        .expect("damage");
    assert_eq!(f.load().expect("oldest preserved"), f.snapshot(1));
}

#[test]
fn changing_a_single_fingerprint_field_invalidates_a_row_without_losing_the_predecessor() {
    for mutation in [
        "driver='other'",
        "driver='Fixture/1'",
        "driver='bad format'",
        "driver=CAST(x'610062' AS TEXT)",
        "driver=CAST(x'ff' AS TEXT)",
        "context=zeroblob(32)",
        "piece_count=3",
        "verified=x'02'",
        "needs_recheck=1",
        "counters=zeroblob(49)",
        "digest=zeroblob(32)",
    ] {
        let f = Fixture::new();
        f.save(1).expect("old");
        f.save(2).expect("new");
        f.db.execute(
            &format!("UPDATE checkpoints SET {mutation} WHERE serial=2"),
            [],
        )
        .expect("damage");
        assert_eq!(f.load().expect("fallback"), f.snapshot(1), "{mutation}");
    }
}

#[test]
fn a_different_driver_round_trips_exactly_without_any_adapter_specific_configuration() {
    let mut f = Fixture::new();
    f.format = DriverFormat::new("X").expect("minimum");
    f.save(1).expect("short name");
    let first = f.load().expect("one byte");
    assert_eq!(first.format(), &f.format);
    f.format = DriverFormat::new(&"A.x/+_-9".repeat(8)).expect("maximum");
    f.save(2).expect("long name");
    let second = f.load().expect("64 bytes");
    assert_eq!(second.format(), &f.format);
    assert_ne!(first.format(), second.format());
    for invalid in [String::new(), "A".repeat(65)] {
        assert!(
            f.db.execute("UPDATE checkpoints SET driver=?1 WHERE serial=2", [invalid])
                .is_err()
        );
    }
    f.db.execute("UPDATE checkpoints SET driver='X' WHERE serial=2", [])
        .expect("copy a valid name");
    assert_eq!(f.load().expect("intact predecessor"), first);
    f.db.execute("UPDATE checkpoints SET driver='x' WHERE serial=1", [])
        .expect("alter case");
    assert!(matches!(f.load(), Err(StoreError::Corrupt)));
}

#[test]
fn a_new_selection_never_falls_back_to_an_older_layout_even_if_every_piece_matches() {
    let mut f = Fixture::new();
    f.save(1).expect("first");
    let earlier = f.choice.clone();
    f.choice = earlier.for_recheck(earlier.key()).expect("recheck");
    f.db.execute_batch(
        "INSERT INTO selections VALUES(3,2); UPDATE selection_heads SET confirmed_version=2;",
    )
    .expect("new choice");
    assert!(matches!(f.load(), Err(StoreError::StalePlan)));
    f.save(2).expect("new selection");
    assert_eq!(f.load().expect("newer"), f.snapshot(2));
    f.db.execute(
        "UPDATE checkpoints SET digest=zeroblob(32) WHERE serial=2",
        [],
    )
    .expect("damage");
    assert!(matches!(f.load(), Err(StoreError::Corrupt)));
    f.choice = earlier;
    assert_eq!(f.load().expect("old selection only"), f.snapshot(1));
}

#[test]
fn a_malformed_active_meter_preserves_the_older_slot_and_never_becomes_zero() {
    for length in [0, 1, 7, 8, 9] {
        let f = Fixture::new();
        f.save(1).expect("zero active time");
        f.save(2).expect("successor");
        let absent: bool =
            f.db.query_row(
                "SELECT active_counter IS NULL FROM checkpoints WHERE serial=2",
                [],
                |row| row.get(0),
            )
            .expect("canonical zero");
        assert!(absent);
        assert_eq!(f.load().expect("zero meter").stats().active_counter_ms(), 0);
        // Simulate storage damage, including a noncanonical eight-byte zero.
        f.db.execute_batch("PRAGMA ignore_check_constraints=ON")
            .expect("inject damage");
        f.db.execute(
            "UPDATE checkpoints SET active_counter=zeroblob(?1) WHERE serial=2",
            [length],
        )
        .expect("damage latest");
        f.db.execute_batch("PRAGMA ignore_check_constraints=OFF")
            .expect("restore constraints");
        assert_eq!(f.load().expect("fallback"), f.snapshot(1));
        f.save(3).expect("replace damaged slot");
        assert_eq!(f.count(), 2);
        assert_eq!(f.load().expect("replacement"), f.snapshot(3));
        f.db.execute(
            "UPDATE checkpoints SET active_counter=x'0000000000000001' WHERE serial=3",
            [],
        )
        .expect("damage replacement");
        assert_eq!(f.load().expect("retained predecessor"), f.snapshot(1));
        f.db.execute(
            "UPDATE checkpoints SET active_counter=x'0000000000000001'",
            [],
        )
        .expect("change bound meters");
        assert!(matches!(f.load(), Err(StoreError::Corrupt)));
    }
}
