//! Decode adversarial replies without relying on native scheduling or publishing a partial page.

use super::*;
use ffi::{Alert, Batch};

fn batch(count: u32) -> Batch {
    Batch {
        count,
        more: 0,
        loss_epoch: 0,
    }
}

fn stats(sequence: u64) -> Alert {
    Alert {
        sequence,
        payload_bytes: u64::MAX,
        kind: 1,
        reserved: 0,
    }
}

fn dropped(sequence: u64) -> Alert {
    Alert {
        sequence,
        payload_bytes: 0,
        kind: 2,
        reserved: 0,
    }
}

#[test]
fn a_later_loss_notice_invalidates_the_first_page_and_future_empty_polls() {
    let mut stream = AlertStream::default();
    let mut output = [stats(1)];
    let first = stream
        .decode(
            Batch {
                loss_epoch: 1,
                count: 1,
                more: 1,
            },
            &output,
        )
        .expect("first");
    assert_eq!(first.loss_epoch(), 1);
    assert!(first.more());
    output[0] = dropped(2);
    let second = stream
        .decode(
            Batch {
                loss_epoch: 1,
                ..batch(1)
            },
            &output,
        )
        .expect("second");
    assert_eq!(second.loss_epoch(), 1);
    assert!(!second.more());
    assert!(matches!(second.alerts(), [NativeAlert::Dropped { sequence }] if sequence.get() == 2));

    let empty = stream
        .decode(
            Batch {
                loss_epoch: 1,
                ..batch(0)
            },
            &output,
        )
        .expect("empty");
    assert!(empty.alerts().is_empty());
    assert_eq!(empty.loss_epoch(), 1);
    assert!(!empty.more());
    assert_eq!(stream.decode(batch(0), &output), Err(NativeError::Protocol));
    assert_eq!(
        stream.decode(
            Batch {
                loss_epoch: 1,
                ..batch(1)
            },
            &[dropped(3)]
        ),
        Err(NativeError::Protocol)
    );
    let third = stream
        .decode(
            Batch {
                loss_epoch: 2,
                ..batch(1)
            },
            &[dropped(3)],
        )
        .expect("another loss");
    assert_eq!(third.loss_epoch(), 2);
    assert!(matches!(
        first.alerts(),
        [NativeAlert::Stats { sequence, payload_bytes: u64::MAX }] if sequence.get() == 1
    ));
}

#[test]
fn an_invalid_count_or_continuation_cannot_publish_or_advance_any_alert() {
    let mut stream = AlertStream::default();
    for bad in [
        batch(2),
        batch(u32::MAX),
        Batch {
            more: 1,
            ..batch(0)
        },
        Batch {
            more: 2,
            ..batch(1)
        },
        Batch {
            more: u32::MAX,
            ..batch(1)
        },
    ] {
        assert_eq!(stream.decode(bad, &[stats(1)]), Err(NativeError::Protocol));
    }
    let page = stream
        .decode(batch(1), &[stats(1), dropped(2)])
        .expect("only the declared prefix");
    assert_eq!(page.alerts().len(), 1);
    assert_eq!(page.alerts()[0].sequence(), 1);
}

#[test]
fn a_continuation_must_deliver_a_copy_from_the_same_capture() {
    let mut stream = AlertStream::default();
    let first = Batch {
        more: 1,
        ..batch(1)
    };
    stream
        .decode(first, &[stats(1)])
        .expect("continuation promised");
    assert_eq!(
        stream.decode(batch(0), &[stats(2)]),
        Err(NativeError::Protocol)
    );
    let changed = Batch {
        loss_epoch: 1,
        ..batch(1)
    };
    assert_eq!(
        stream.decode(changed, &[dropped(2)]),
        Err(NativeError::Protocol)
    );
    let last = stream.decode(batch(1), &[stats(2)]).expect("same capture");
    assert!(!last.more());
    let next = Batch {
        loss_epoch: 1,
        ..batch(1)
    };
    stream.decode(next, &[dropped(3)]).expect("new capture");
}

#[test]
fn a_bad_record_rolls_back_the_entire_page_including_its_loss_marker() {
    let mut stream = AlertStream::default();
    for record in [
        stats(0),
        stats(1),
        Alert {
            reserved: 1,
            ..stats(2)
        },
        Alert {
            kind: 0,
            ..stats(2)
        },
        Alert {
            kind: u32::MAX,
            ..stats(2)
        },
        Alert {
            payload_bytes: 1,
            ..dropped(2)
        },
        dropped(2),
    ] {
        let response = Batch {
            loss_epoch: 1,
            ..batch(2)
        };
        assert_eq!(
            stream.decode(response, &[dropped(1), record]),
            Err(NativeError::Protocol)
        );
    }
    assert_eq!(
        stream.decode(batch(1), &[dropped(1)]),
        Err(NativeError::Protocol)
    );
    let page = stream
        .decode(batch(1), &[stats(1)])
        .expect("uncorrupted stream");
    assert_eq!(page.loss_epoch(), 0);
    assert_eq!(page.alerts()[0].sequence(), 1);
}

#[test]
fn the_sequence_starts_at_one_and_cannot_repeat_reverse_or_wrap_across_pages() {
    let mut stream = AlertStream::default();
    for start in [0, 2, u64::MAX] {
        assert_eq!(
            stream.decode(batch(1), &[stats(start)]),
            Err(NativeError::Protocol)
        );
    }
    stream
        .decode(batch(2), &[stats(1), stats(2)])
        .expect("ordered samples");
    for next in [0, 1, 2, 4, u64::MAX] {
        assert_eq!(
            stream.decode(batch(1), &[stats(next)]),
            Err(NativeError::Protocol)
        );
    }
    stream.decode(batch(1), &[stats(3)]).expect("next sample");
    let mut stream = AlertStream {
        last_sequence: u64::MAX - 1,
        ..AlertStream::default()
    };
    stream
        .decode(batch(1), &[stats(u64::MAX)])
        .expect("last possible sample");
    for next in [0, 1, u64::MAX] {
        assert_eq!(
            stream.decode(batch(1), &[stats(next)]),
            Err(NativeError::Protocol)
        );
    }
}

#[test]
fn a_page_cannot_skip_an_item_or_finish_before_its_announced_loss_notice() {
    let mut stream = AlertStream::default();
    assert_eq!(
        stream.decode(batch(2), &[stats(1), stats(3)]),
        Err(NativeError::Protocol)
    );
    let continuation = Batch {
        count: 1,
        loss_epoch: 1,
        more: 1,
    };
    stream
        .decode(continuation, &[stats(1)])
        .expect("loss announced");
    for count in [0, 1] {
        let last = Batch {
            count,
            loss_epoch: 1,
            more: 0,
        };
        assert_eq!(stream.decode(last, &[stats(2)]), Err(NativeError::Protocol));
    }
    let last = Batch {
        count: 1,
        loss_epoch: 1,
        more: 0,
    };
    let page = stream
        .decode(last, &[dropped(2)])
        .expect("all notices accounted for");
    assert_eq!(page.alerts()[0].sequence(), 2);
    assert!(!page.more());
}
