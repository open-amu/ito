//! Force a gap between deadline submissions within one real read. Only
//! the test peer controls the delivery of blocks, never the picker.

#[path = "controlled/peer.rs"]
mod peer;

use super::{COUNT, PREFIX_PIECES, SIZE, Trace, payload};
use crate::{DriverError, Selection, Trial, poll, transfer};
use ito_domain::{FileId, Session};
use ito_ports::{
    playback::{PieceRequest, PlaybackDriver},
    session::DriverSession,
    store::StoreFailure,
};
use peer::Peer;
use std::{
    cell::RefCell,
    collections::BTreeSet,
    time::{Duration, Instant},
};

// Fill the negotiated queue before each deadline, regardless of picker order.
const DEPTH: usize = PREFIX_PIECES;

struct Replies {
    peer: Peer,
    incoming: Vec<(u8, usize)>,
    queued: [usize; COUNT],
    sent: usize,
}

impl Replies {
    fn expect(&mut self, kind: u8, mut pieces: BTreeSet<usize>) {
        while !pieces.is_empty() {
            let (actual, index) = self.peer.block();
            assert_eq!(actual, kind);
            assert!(pieces.remove(&index), "unexpected block {index}");
            self.incoming.push((kind, index));
            if kind == 6 {
                self.queued[index] += 1;
            }
        }
    }

    fn release(&mut self, index: usize) {
        assert!(self.queued[index] > 0);
        for _ in 0..self.queued[index] {
            self.peer.reply(index);
            self.sent += 1;
        }
        self.queued[index] = 0;
    }
}

struct Reads<'a> {
    trial: &'a Trial,
    replies: RefCell<Replies>,
}

impl DriverSession for Reads<'_> {
    fn session(&self) -> Session {
        self.trial.driver.session()
    }
}

impl PlaybackDriver for Reads<'_> {
    fn request_piece(&self, request: PieceRequest, deadline_ms: u32) -> Result<(), StoreFailure> {
        let driver = &self.trial.driver;
        let i = request.index as usize;
        if i < PREFIX_PIECES {
            return driver.request_piece(request, deadline_ms);
        }
        let mut replies = self.replies.borrow_mut();
        let end = COUNT.min(i + DEPTH);
        replies.expect(6, (i..end).collect());
        if end < COUNT {
            replies.peer.offer(end);
        }
        assert_eq!(driver.have(request.binding, request.index), Ok(false));
        driver.request_piece(request, deadline_ms)?;
        // While this block is withheld it is the sole time-critical
        // piece. A pass must cancel every other on-wire request exactly once.
        replies.expect(8, (i + 1..end).collect());
        replies.release(i);
        poll("empty deadline set", || {
            driver
                .have(request.binding, request.index)
                .expect("inventory")
                .then_some(())
        });
        Ok(())
    }

    fn poll_piece(&self, request: PieceRequest) -> Result<Option<Vec<u8>>, StoreFailure> {
        self.trial.driver.poll_piece(request)
    }

    fn cancel_piece(&self, request: PieceRequest) -> Result<(), StoreFailure> {
        self.trial.driver.cancel_piece(request)
    }
}

#[test]
fn one_read_repeatedly_cancels_ordinary_blocks_after_the_previous_deadline_clears() {
    let (mut peer, trial) = Peer::connect();
    let manifest = poll("metadata", || {
        let observed = match trial.driver.pump(trial.binding) {
            Err(DriverError::Pending) => return None,
            result => result.expect("layout"),
        };
        (observed.checked && observed.idle).then_some(observed.manifest)
    });
    let file = FileId::new(1).expect("file");
    let choice = Selection::new(&manifest, manifest.manifest_id(), &[file]).expect("select");
    let task = trial.select(choice.clone());
    trial.driver.start_transfer(&task).expect("start");
    let mut prefix: BTreeSet<_> = (0..PREFIX_PIECES).collect();
    while !prefix.is_empty() {
        let (kind, index) = peer.block();
        assert_eq!(kind, 6);
        assert!(prefix.remove(&index));
    }
    // If the prefix completes first, NOT_INTERESTED ends slow start and
    // the picker can shrink its queue before the next pieces are offered.
    for index in PREFIX_PIECES..PREFIX_PIECES + DEPTH {
        peer.offer(index);
    }
    for index in 0..PREFIX_PIECES {
        peer.reply(index);
    }
    let first = transfer::wait_for_pieces(&trial, 0..PREFIX_PIECES as u32);
    assert_eq!(first.network_bytes, (PREFIX_PIECES * SIZE) as u64);
    let reads = Reads {
        trial: &trial,
        replies: RefCell::new(Replies {
            peer,
            incoming: Vec::new(),
            queued: [0; COUNT],
            sent: 0,
        }),
    };
    let mut playback = trial
        .host
        .files(&trial.root)
        .playback(
            trial.client.scope,
            task.execution().task,
            choice.key(),
            &reads,
        )
        .expect("playback");
    let reader = playback.open(file).expect("reader");
    let expected = payload();
    let ticket = playback
        .seek(
            reader,
            0,
            expected.len() as i64,
            Instant::now() + Duration::from_secs(20),
        )
        .expect("all");
    transfer::verify(&mut playback, ticket, &expected);
    playback.close().expect("close");
    let replies = reads.replies.into_inner();
    assert_eq!(replies.queued, [0; COUNT]);
    let cancelled: usize = (PREFIX_PIECES..COUNT)
        .map(|i| (COUNT - i).min(DEPTH) - 1)
        .sum();
    assert_eq!(replies.sent, super::MISSING + cancelled);
    assert_eq!(replies.incoming.len(), replies.sent + cancelled);
    assert!(replies.incoming.len() > 4 * COUNT);
    transfer::wait_for_pieces(&trial, 0..COUNT as u32);
    // The last useful block can verify ahead of its delayed duplicates.
    let sent = ((PREFIX_PIECES + replies.sent) * SIZE) as u64;
    poll("all delayed replies received", || {
        let done = trial.driver.pump(trial.binding).expect("transfer");
        assert!(done.network_bytes <= sent);
        (done.network_bytes == sent).then_some(())
    });
    trial.retire();
    // Replay the actual incoming messages against the original immediate
    // WAN reply policy only after checking every delayed TCP send above.
    let mut trace = Trace::default();
    for (kind, index) in replies.incoming {
        trace.record(kind, index);
        if kind == 6 {
            trace.record(7, index);
        }
    }
    assert_eq!(trace.repeated(), replies.sent - (COUNT - PREFIX_PIECES));
}
