//! Saturate without racing the worker. The oldest ordinary job must run
//! after at most four urgent jobs and accepted work must survive sealing.

mod network;

use std::{sync::mpsc, time::Instant};

use super::{Consumer, Queue};
use crate::{Result, StoreError, writer::WriteConnection};

#[test]
fn saturation_reserves_space_for_stops_and_limits_the_urgent_burst() -> Result<()> {
    let queue = Queue::default();
    let (completed, received) = mpsc::channel();
    let push = |urgent, number| {
        let completed = completed.clone();
        queue.push(
            urgent,
            Box::new(move |_| completed.send(number).expect("receiver")),
        )
    };
    for number in 0..56 {
        push(false, number)?;
    }
    assert!(matches!(push(false, 56), Err(StoreError::Busy)));
    for number in 56..64 {
        push(true, number)?;
    }
    assert!(matches!(push(true, 64), Err(StoreError::Busy)));
    queue.seal()?;
    assert!(matches!(push(true, 64), Err(StoreError::Closed)));
    assert!(!queue.drained(Instant::now())?);
    queue.close();
    let mut writer = WriteConnection::new(rusqlite::Connection::open_in_memory()?)?;
    while let Some(next) = queue.pop() {
        next(&mut writer);
    }
    let order: Vec<_> = received.try_iter().collect();
    assert_eq!(&order[..10], &[56, 57, 58, 59, 0, 60, 61, 62, 63, 1]);
    assert_eq!(order[10..], (2..56).collect::<Vec<_>>());
    Ok(())
}

#[test]
fn losing_the_worker_disconnects_every_waiter_and_closes_both_lanes() -> Result<()> {
    let queue = Queue::default();
    let (reply, wait) = mpsc::sync_channel(1);
    {
        let _consumer = Consumer(&queue);
        queue.push(false, Box::new(move |_| reply.send(()).expect("reply")))?;
    }
    assert_eq!(wait.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    for urgent in [true, false] {
        assert!(matches!(
            queue.push(urgent, Box::new(|_| {})),
            Err(StoreError::Closed)
        ));
    }
    Ok(())
}
