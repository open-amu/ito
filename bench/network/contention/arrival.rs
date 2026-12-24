//! One fixed clock per workload. Neither SQLite nor playback completion
//! can slow the producer. A full FIFO still records the original arrival.

use std::{
    fs::File,
    io::{BufWriter, Write},
    sync::mpsc::{TrySendError, sync_channel},
    thread,
    time::{Duration, Instant},
};

pub(super) const DEADLINE: Duration = Duration::from_secs(1);

pub(super) struct Arrival {
    pub(super) ordinal: u32,
    pub(super) due: Instant,
}

pub(super) enum Outcome {
    Completed { accepted: u128, pause: bool },
    Rejected,
    Timeout,
    NoPiece,
}

pub(super) struct Sample {
    ordinal: u32,
    lag: u128,
    result: Outcome,
    elapsed: u128,
}

impl Arrival {
    fn record(&self, start: Instant, result: Outcome) -> Sample {
        Sample {
            ordinal: self.ordinal,
            lag: (start - self.due).as_nanos(),
            result,
            elapsed: self.due.elapsed().as_nanos(),
        }
    }
}

pub(super) fn run(
    start: Instant,
    seconds: u32,
    rate: u32,
    mut submit: impl FnMut(&Arrival) -> Outcome + Send,
) -> Vec<Sample> {
    let count = seconds * rate;
    let tick = Duration::from_secs(1) / rate;
    thread::scope(|scope| {
        let (send, receive) = sync_channel::<Arrival>(16);
        let worker = scope.spawn(move || {
            let mut completed = Vec::new();
            for arrival in receive {
                let begin = Instant::now();
                let result = if begin - arrival.due >= DEADLINE {
                    Outcome::Timeout
                } else {
                    submit(&arrival)
                };
                completed.push(arrival.record(begin, result));
            }
            completed
        });
        let mut rows = Vec::with_capacity(count as usize);
        for ordinal in 0..count {
            let due = start + tick * ordinal;
            while let Some(wait) = due.checked_duration_since(Instant::now()) {
                thread::park_timeout(wait);
            }
            match send.try_send(Arrival { ordinal, due }) {
                Ok(()) => {}
                Err(TrySendError::Full(arrival)) => {
                    rows.push(arrival.record(Instant::now(), Outcome::Rejected));
                }
                Err(TrySendError::Disconnected(_)) => panic!("lost workload worker"),
            }
        }
        drop(send);
        rows.extend(worker.join().expect("workload"));
        rows.sort_unstable_by_key(|sample| sample.ordinal);
        assert_eq!(rows.len(), count as usize);
        rows
    })
}

// Materialize the bounded vectors only after the final throughput sample.
pub(super) fn save(path: &str, rows: Vec<Sample>) {
    let mut file = BufWriter::new(File::create_new(path).expect("private measurements"));
    for row in rows {
        let (state, accepted, pause) = match row.result {
            Outcome::Completed { accepted, pause } => (
                if row.elapsed >= DEADLINE.as_nanos() {
                    2
                } else {
                    0
                },
                accepted,
                u8::from(pause),
            ),
            Outcome::Rejected => (1, 0, 0),
            Outcome::Timeout => (2, 0, 0),
            Outcome::NoPiece => (3, 0, 0),
        };
        writeln!(
            file,
            "{} {} {state} {accepted} {} {pause}",
            row.ordinal, row.lag, row.elapsed
        )
        .expect("write observations");
    }
    file.flush().expect("drain observations");
}
