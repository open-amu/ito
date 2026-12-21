//! Pin a real WAL reader across a deterministic storm of progress signals.
//! Compare frame counts, not device-dependent sync latency or file reuse.

use super::*;
use rusqlite::Connection;

fn frames(db: &Connection) -> (u64, u64) {
    db.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
        Ok((row.get(1)?, row.get(2)?))
    })
    .expect("passive checkpoint")
}

fn counts(db: &Connection) -> (u64, u64) {
    db.query_row(
        "SELECT (SELECT count(*) FROM checkpoints),
        (SELECT count(*) FROM events WHERE kind='checkpoint')",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .expect("records and events")
}

#[test]
fn a_slow_reader_retains_only_the_frames_of_due_samples_and_releasing_it_drains_the_wal() {
    let t = installed();
    let before = t.snapshot();
    let driver = Observer::new(&t);
    let clock = Clock::default();
    let monitor = Connection::open(t.db.path()).expect("separate maintenance connection");
    monitor
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .expect("initial boundary");
    let reader = t.db.reader();
    reader.execute_batch("BEGIN").expect("hold WAL snapshot");
    assert_eq!(counts(&reader), (0, 0));
    let mut previous = 0;
    const INTERVALS: u64 = 20;
    const SIGNALS: u64 = 3_000;
    for interval in 0..INTERVALS {
        let offset = 30_000 * interval;
        clock.set(offset);
        driver.downloaded.set(interval * SIGNALS + 1);
        let saved = sample(&t, &driver, &clock);
        assert_eq!(saved.serial().get(), interval + 1);
        assert_eq!(saved.stats().downloaded_bytes(), interval * SIGNALS + 1);
        let (written, copied) = frames(&monitor);
        assert!(written > previous);
        assert_eq!(copied, 0);
        for signal in 1..SIGNALS {
            clock.set(offset + signal * 10);
            driver.downloaded.set(interval * SIGNALS + signal + 1);
            assert_eq!(
                tick(&t, &driver, &clock),
                Ok(Periodic::Deferred(Duration::from_millis(
                    30_000 - signal * 10
                )))
            );
        }
        assert_eq!(frames(&monitor), (written, 0));
        assert_eq!(counts(&reader), (0, 0));
        assert_eq!(counts(&monitor), ((interval + 1).min(2), interval + 1));
        previous = written;
    }
    let page_size: u64 = monitor
        .query_row("PRAGMA page_size", [], |r| r.get(0))
        .expect("page size");
    reader
        .execute_batch("ROLLBACK")
        .expect("release old snapshot");
    assert_eq!(frames(&monitor), (previous, previous));
    assert_eq!(counts(&reader), (2, INTERVALS));
    assert_eq!(u64::from(driver.calls()), INTERVALS);
    assert_eq!(
        t.snapshot().revision().get(),
        before.revision().get() + INTERVALS
    );
    assert_eq!(t.host.scheduler.usage(), Ok(Capacity::default()));
    eprintln!(
        "signals={} captures={INTERVALS} page={page_size} frames={previous} wal_bytes={} copied=0->{previous}",
        INTERVALS * SIGNALS,
        32 + previous * (page_size + 24)
    );
}
