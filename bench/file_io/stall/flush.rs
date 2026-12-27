//! Each early request covers the file. Only the owner can finish a checkpoint.

use std::{
    fs::File,
    sync::mpsc::{Receiver, SyncSender, sync_channel},
    thread::{Scope, ScopedJoinHandle},
    time::Instant,
};

use super::{MIB, SECOND, Stamp, WINDOW, now, pieces::Pieces};

// Reserve for the fastest arm and smallest batch before starting the clock.
const MAX_EARLY: usize = (150 * (WINDOW / SECOND) / 8) as usize;

/// The arm owns the helper and its independently opened file. One rendezvous,
/// one reply slot and at most one outstanding flush. Closing the sender stops
/// the worker. The scope also joins it on unwind.
enum Route<'a> {
    None,
    Owner,
    Helper {
        command: SyncSender<Instant>,
        pending: bool,
        reply: Receiver<[u64; 2]>,
        thread: ScopedJoinHandle<'a, ()>,
    },
}

pub(super) struct Flushes<'a> {
    route: Route<'a>,
    batch_bytes: u64,
    early: Vec<[u64; 2]>,
    epoch: Instant,
}

fn sync(file: &File, epoch: Instant) -> [u64; 2] {
    let start = now(epoch);
    file.sync_all().expect("flush failed");
    [start, now(epoch)]
}

impl<'a> Flushes<'a> {
    pub(super) fn start<'env>(
        arm: &str,
        batch_mib: u64,
        scope: &'a Scope<'a, 'env>,
        pieces: &Pieces,
        file: &File,
    ) -> Self {
        let route = match arm {
            "A" => Route::None,
            "C" => Route::Owner,
            "B" => {
                // A duplicate would still serialize with the owner's file object.
                let other = pieces.reopen(file);
                let (command, work) = sync_channel(0);
                let (report, reply) = sync_channel(1);
                let thread = scope.spawn(move || {
                    while let Ok(clock) = work.recv() {
                        if report.send(sync(&other, clock)).is_err() {
                            break;
                        }
                    }
                });
                Route::Helper {
                    command,
                    reply,
                    thread,
                    pending: false,
                }
            }
            _ => panic!("unexpected arm"),
        };
        Self {
            route,
            batch_bytes: batch_mib.checked_mul(MIB as u64).expect("bounded batch"),
            early: Vec::with_capacity(MAX_EARLY),
            epoch: Instant::now(),
        }
    }

    pub(super) fn clock(&self) -> Instant {
        self.epoch
    }

    fn drain(&mut self) {
        if let Route::Helper { reply, pending, .. } = &mut self.route
            && *pending
        {
            self.early.push(reply.recv().expect("flush worker failed"));
            *pending = false;
        }
    }

    pub(super) fn written(&mut self, file: &File, bytes: u64) {
        if !bytes.is_multiple_of(self.batch_bytes) {
            return;
        }
        self.drain();
        match &mut self.route {
            Route::None => {}
            Route::Owner => self.early.push(sync(file, self.epoch)),
            Route::Helper {
                command, pending, ..
            } => {
                command.send(self.epoch).expect("flush worker exited");
                *pending = true;
            }
        }
    }

    pub(super) fn checkpoint(&mut self, file: &File) -> Stamp {
        let start = now(self.epoch);
        self.drain();
        let [owner, end] = sync(file, self.epoch);
        [start, owner, end]
    }

    pub(super) fn finish(mut self, file: &File) -> (Stamp, Vec<[u64; 2]>) {
        let last = self.checkpoint(file);
        if let Route::Helper {
            command, thread, ..
        } = self.route
        {
            drop(command);
            thread.join().expect("flush worker failed");
        }
        (last, self.early)
    }
}
