//! Preserve the order of a single peer's block exchange across a panic.
//! Never include addresses, bytes or free-form error messages in the report.

#[path = "resume/layout.rs"]
mod layout;
pub(crate) use layout::*;

pub(crate) const PREFIX_PIECES: usize = 4;

#[derive(Default)]
pub(crate) struct Trace(Vec<(u8, usize)>);

impl Trace {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn record(&mut self, kind: u8, index: usize) {
        self.0.push((kind, index));
        assert!((PREFIX_PIECES..COUNT).contains(&index));
        if kind != 7 {
            assert!(self.0.len() <= 4 * COUNT);
        }
    }

    // Check after the last send to keep the timing of late replies intact.
    // The WAN seed answers every request, even one cancelled in flight.
    pub(crate) fn repeated(&self) -> usize {
        let mut last = [0; COUNT];
        let mut repeated = 0;
        for &(kind, index) in &self.0 {
            match (last[index], kind) {
                (0, 6) | (6, 7) | (7, 8) => {}
                (8, 6) => repeated += 1,
                _ => panic!("unpaired block on resume"),
            }
            last[index] = kind;
        }
        assert!(last[PREFIX_PIECES..].iter().all(|v| matches!(v, 7 | 8)));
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
