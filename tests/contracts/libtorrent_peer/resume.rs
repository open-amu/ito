//! Preserve the order of a single peer's block exchange across a panic.
//! Never include addresses, bytes or free-form error messages in the report.

#[path = "resume/controlled.rs"]
mod controlled;
#[path = "resume/layout.rs"]
mod layout;
pub(crate) use layout::*;

pub(crate) const PREFIX_PIECES: usize = 4;

// Each missing one-block piece can introduce a deadline once in the
// whole-file read. Eight limits concurrent reads, not successive rounds.
// Another round requires the previous set to drain, so at least one
// more piece is held. DuringRequest also has one timed-out seek before
// that read. Allow even a deferred pass to see every remaining block.
const MISSING: usize = COUNT - PREFIX_PIECES;
const SEEK_ROUNDS: usize = 1;
const MAX_CANCELS: usize = SEEK_ROUNDS * MISSING + MISSING * (MISSING + 1) / 2;
// One request and reply per block, plus at most a cancel, replacement
// request and replacement reply per cancellation on this single peer.
const MAX_FRAMES: usize = 2 * MISSING + 3 * MAX_CANCELS;

#[derive(Default)]
pub(crate) struct Trace(Vec<(u8, usize)>);

impl Trace {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn record(&mut self, kind: u8, index: usize) {
        self.0.push((kind, index));
        assert!((PREFIX_PIECES..COUNT).contains(&index));
        assert!(self.0.len() <= MAX_FRAMES, "resume frame budget");
    }

    // Check after the last send to keep the timing of late replies intact.
    // The WAN seed answers every request, even one cancelled in flight.
    pub(crate) fn repeated(&self) -> usize {
        let mut last = [0; COUNT];
        let mut repeated = 0;
        let mut cancels = [0; COUNT];
        for &(kind, index) in &self.0 {
            match (last[index], kind) {
                (0, 6) | (6, 7) => {}
                (7, 8) => {
                    cancels[index] += 1;
                    assert!(
                        cancels[index] <= MISSING + SEEK_ROUNDS,
                        "per-block cancellation budget"
                    );
                }
                (8, 6) => repeated += 1,
                _ => panic!("unpaired block on resume"),
            }
            last[index] = kind;
        }
        assert!(last[PREFIX_PIECES..].iter().all(|v| matches!(v, 7 | 8)));
        assert!(cancels.iter().sum::<usize>() <= MAX_CANCELS);
        repeated
    }
}

// A peer may panic before the caller joins it, or finish before a read
// fails. Emit once on either path and keep all socket contents private.
impl Drop for Trace {
    fn drop(&mut self) {
        use std::fmt::Write as _;
        let mut line = String::from("ITO_WIRE");
        for &(kind, index) in &self.0 {
            let name = match kind {
                6 => "request",
                7 => "reply",
                8 => "cancel",
                _ => unreachable!(),
            };
            write!(line, " {name}={index}").expect("string");
        }
        eprintln!("{line}");
    }
}

#[test]
fn a_cancelled_reply_allows_exactly_one_replacement() {
    let mut trace = Trace::default();
    assert!(trace.is_empty());
    for index in PREFIX_PIECES..COUNT {
        trace.record(6, index);
        trace.record(7, index);
    }
    trace.record(8, PREFIX_PIECES);
    trace.record(6, PREFIX_PIECES);
    trace.record(7, PREFIX_PIECES);
    assert_eq!(trace.repeated(), 1);
}

#[test]
fn the_last_possible_replacement_fits_but_one_more_frame_fails() {
    let mut trace = Trace::default();
    for index in PREFIX_PIECES..COUNT {
        trace.record(6, index);
        trace.record(7, index);
        for _ in 0..(COUNT - index + SEEK_ROUNDS) {
            trace.record(8, index);
            trace.record(6, index);
            trace.record(7, index);
        }
    }
    assert_eq!(trace.repeated(), MAX_CANCELS);
    assert_eq!(trace.0.len(), MAX_FRAMES);
    assert!(std::panic::catch_unwind(move || trace.record(8, PREFIX_PIECES)).is_err());
}

#[test]
#[should_panic(expected = "per-block cancellation budget")]
fn one_block_cannot_exceed_the_round_limit_even_with_spare_frames() {
    let mut trace = Trace::default();
    for index in PREFIX_PIECES..COUNT {
        trace.record(6, index);
        trace.record(7, index);
    }
    for _ in 0..=MISSING + SEEK_ROUNDS {
        trace.record(8, PREFIX_PIECES);
        trace.record(6, PREFIX_PIECES);
        trace.record(7, PREFIX_PIECES);
    }
    trace.repeated();
}
