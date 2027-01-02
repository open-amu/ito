//! The host's full row can be wider than its durable projection. Charge
//! that actual width, including at the last insertion during catch-up.

use super::*;

#[test]
fn one_more_row_rejects_the_list_without_spending_a_fifth_credit() {
    check_width::<400>();
    check_width::<360>();
    check_width::<256>();
    check_width::<1024>();
}

fn check_width<const N: usize>() {
    type Row<const N: usize> = (Projection, [u8; N]);
    let capacity = Capacity::default();
    let mut rows: Rows<'_, Row<N>> = Rows {
        output: Vec::new(),
        credits: Vec::new(),
        capacity: &capacity,
        project: |entry| (entry, [0; N]),
        record: |row| &row.0,
    };
    let maximum = SNAPSHOTS * SNAPSHOT_BYTES / size_of::<Row<N>>();
    for credits in 1..=SNAPSHOTS {
        let count = credits * SNAPSHOT_BYTES / size_of::<Row<N>>();
        rows.reserve(count).expect("exact budget");
        assert_eq!(rows.credits.len(), credits);
        assert!(rows.output.capacity() >= count);
        assert!(rows.output.capacity() * size_of::<Row<N>>() <= credits * SNAPSHOT_BYTES);
    }
    assert_eq!(rows.reserve(maximum + 1), Err(StoreFailure::QuotaExceeded));
    assert_eq!(rows.credits.len(), SNAPSHOTS);
    assert_eq!(capacity.snapshot().err(), Some(StoreFailure::Busy));
    assert_eq!(rows.reserve(usize::MAX), Err(StoreFailure::OutOfRange));
    drop(rows);
    let _returned = (0..SNAPSHOTS)
        .map(|_| capacity.snapshot().expect("returned"))
        .collect::<Vec<_>>();
    assert_eq!(capacity.snapshot().err(), Some(StoreFailure::Busy));
}
