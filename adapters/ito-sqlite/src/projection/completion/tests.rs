//! Both coverage values can reach the layout limit independently of
//! the range representable by a signed SQLite integer.

use super::*;

#[test]
fn selection_progress_outside_sqlite_integer_range_never_wraps() {
    let limit = i64::MAX as u64;
    let complete = SelectionProgress::new(Completion::AllVerified, limit, limit).expect("limit");
    assert_eq!(
        encode(complete).expect("fits"),
        ("all_verified", i64::MAX, i64::MAX)
    );
    for progress in [
        SelectionProgress::new(Completion::Incomplete, 0, limit + 1),
        SelectionProgress::new(Completion::AllVerified, u64::MAX, u64::MAX),
    ] {
        assert!(matches!(
            encode(progress.expect("layout")),
            Err(StoreError::OutOfRange)
        ));
    }
}

#[test]
fn a_partial_or_inconsistent_row_is_corrupt_even_without_check_constraints() -> Result<()> {
    let db = Connection::open_in_memory()?;
    let mut query =
        db.prepare("SELECT ?1 AS completion,?2 AS verified_bytes,?3 AS wanted_bytes")?;
    for (label, verified, wanted) in [
        (None, Some(0), None),
        (None, None, Some(1)),
        (Some("incomplete"), None, Some(1)),
        (Some("incomplete"), Some(0), None),
        (Some("incomplete"), Some(-1), Some(1)),
        (Some("incomplete"), Some(1), Some(1)),
        (Some("wanted_only"), Some(0), Some(1)),
        (Some("all_verified"), Some(0), Some(1)),
        (Some("all_verified"), Some(2), Some(1)),
    ] {
        let mut rows = query.query(params![label, verified, wanted])?;
        assert!(matches!(
            decode(rows.next()?.expect("progress")),
            Err(StoreError::Corrupt)
        ));
    }
    Ok(())
}
