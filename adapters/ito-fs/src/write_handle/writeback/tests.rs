//! Control the worker at the flush boundary so a fast disk cannot hide
//! blocking checks, lost replies or reuse after a failed batch.

use std::{env, time::Duration};

use ito_ports::store::StoreFailure::Unavailable;

use super::*;

fn open() -> Result<File> {
    // Only the injected callback uses this handle. No data is written.
    File::open(env::current_exe().expect("test executable")).map_err(|_| Unavailable)
}

#[test]
fn an_idle_writer_stays_threadless_and_can_move_between_owners() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Writeback>();
    let mut writer = Writeback::default();
    writer.check().expect("idle check");
    writer.drain().expect("idle drain");
    writer.stop().expect("idle stop");
    assert!(matches!(writer.phase, Phase::Stopped));
}

#[test]
fn checking_a_blocked_flush_returns_before_the_worker_is_released() {
    let (started, entered) = sync_channel(1);
    let (release, wait) = sync_channel(1);
    let wait = Mutex::new(wait);
    let mut writer = Writeback::with_flush(move |_| {
        started.send(()).expect("signal flush");
        wait.lock()
            .expect("release channel")
            .recv_timeout(Duration::from_secs(30))
            .expect("release flush");
        Ok(())
    });
    writer.request(Object::new(1, 2), open).expect("submit");
    entered.recv().expect("flush started");
    writer.check().expect("pending flush");
    release.send(()).expect("worker still waiting");
    writer.drain().expect("flush completed");
    writer.check().expect("cached handle");
    writer.stop().expect("join");
}

#[test]
fn only_the_same_object_reuses_the_handle_and_stop_retires_the_worker() {
    let (report, calls) = sync_channel(4);
    let mut writer = Writeback::with_flush(move |_| {
        report.send(thread::current().id()).expect("record flush");
        Ok(())
    });
    let first = Object::new(1, 2);
    let other_volume = Object::new(2, 2);
    let mut opened = 0;
    let mut acquire = || {
        opened += 1;
        open()
    };
    writer.request(first, &mut acquire).expect("first batch");
    writer.drain().expect("checkpoint");
    writer.request(first, &mut acquire).expect("same object");
    writer.request(other_volume, &mut acquire).expect("switch");
    writer.stop().expect("detach");
    writer.request(other_volume, acquire).expect("restart");
    writer.stop().expect("close");
    assert_eq!(opened, 3);
    let threads: Vec<_> = calls.try_iter().collect();
    assert_eq!(threads.len(), 4);
    assert_ne!(threads[0], thread::current().id());
    assert_eq!(threads[0], threads[1]);
    assert_eq!(threads[1], threads[2]);
    assert_ne!(threads[2], threads[3]);
}

fn assert_failure_survives_stop(writer: &mut Writeback) {
    assert_eq!(writer.check(), Err(OutcomeUnknown));
    assert_eq!(writer.drain(), Err(OutcomeUnknown));
    assert_eq!(writer.stop(), Err(OutcomeUnknown));
    assert!(matches!(writer.phase, Phase::Failed));
    assert_eq!(writer.request(Object::new(1, 2), open), Err(OutcomeUnknown));
    assert_eq!(writer.stop(), Err(OutcomeUnknown));
}

#[test]
fn a_check_collects_an_available_reply_and_latches_a_lost_one() {
    for success in [false, true] {
        let object = Object::new(1, 2);
        let (command, _requests) = sync_channel(1);
        let (report, reply) = sync_channel(1);
        if success {
            report.send(open()).expect("reply");
        }
        drop(report);
        let mut writer = Writeback {
            phase: Phase::Running(Worker {
                command,
                reply: Mutex::new(reply),
                thread: thread::spawn(|| ()),
                slot: Slot::Pending(object),
            }),
            flush: None,
        };
        if success {
            writer.check().expect("collected");
            let Phase::Running(worker) = &writer.phase else {
                panic!("worker retired before stop");
            };
            assert!(matches!(worker.slot, Slot::Cached(key, _) if key == object));
            writer.stop().expect("release cached file");
        } else {
            assert_eq!(writer.check(), Err(OutcomeUnknown));
            assert_failure_survives_stop(&mut writer);
        }
    }
}

#[test]
fn a_reopen_failure_after_a_write_is_uncertain_even_on_the_first_batch() {
    for already_running in [false, true] {
        let mut writer = Writeback::with_flush(|_| Ok(()));
        if already_running {
            writer.request(Object::new(1, 1), open).expect("start");
        }
        let result = writer.request(Object::new(1, 2), || Err(Unavailable));
        assert_eq!(result, Err(OutcomeUnknown));
        assert_failure_survives_stop(&mut writer);
    }
}

#[test]
fn the_next_batch_collects_a_failed_flush_before_opening_another_file() {
    let mut writer = Writeback::with_flush(|_| Err(io::ErrorKind::Other.into()));
    writer.request(Object::new(1, 1), open).expect("start");
    let mut opened = false;
    let result = writer.request(Object::new(1, 2), || {
        opened = true;
        open()
    });
    assert_eq!(result, Err(OutcomeUnknown));
    assert!(!opened);
    assert_failure_survives_stop(&mut writer);
}

#[test]
fn stop_joins_a_panicked_worker_and_preserves_the_missing_reply() {
    let mut writer = Writeback::with_flush(|_| panic!("lost flush reply"));
    writer.request(Object::new(1, 2), open).expect("start");
    assert_eq!(writer.stop(), Err(OutcomeUnknown));
    assert_failure_survives_stop(&mut writer);
}

#[test]
fn drop_with_a_pending_batch_returns_only_after_the_flush() {
    let (done, flushed) = sync_channel(1);
    let mut writer = Writeback::with_flush(move |_| {
        done.send(()).expect("record completion");
        Ok(())
    });
    writer.request(Object::new(1, 2), open).expect("start");
    drop(writer);
    assert_eq!(flushed.try_recv(), Ok(()));
    assert_eq!(flushed.try_recv(), Err(TryRecvError::Disconnected));
}

#[test]
fn a_full_early_flush_blocks_io_until_the_owner_drains_the_failed_batch() {
    let mut writer = Writeback::with_flush(|_| Err(io::ErrorKind::StorageFull.into()));
    writer.request(Object::new(1, 2), open).expect("submit");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while writer.check().is_ok() {
        assert!(std::time::Instant::now() < deadline, "no flush reply");
        thread::yield_now();
    }
    assert_eq!(writer.check(), Err(OutputFull));
    assert_eq!(writer.drain(), Err(OutputFull));
    assert_eq!(writer.check(), Ok(()));
    writer.stop().expect("join before syncing original pins");
}
