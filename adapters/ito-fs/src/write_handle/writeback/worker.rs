//! Only the owning writer may collect a completed batch. Losing a
//! reply cannot be treated as a known space error.

use super::*;

impl Worker {
    pub(super) fn start(flush: impl Fn(&File) -> io::Result<()> + Send + 'static) -> Result<Self> {
        let (command, requests) = sync_channel::<File>(1);
        let (report, reply) = sync_channel(1);
        let thread = thread::Builder::new()
            .name("ito-writeback".into())
            .spawn(move || {
                while let Ok(file) = requests.recv() {
                    let result = flush(&file)
                        .map(|()| file)
                        .map_err(crate::os::write_failure);
                    if report.send(result).is_err() {
                        break;
                    }
                }
            })
            .map_err(|_| OutcomeUnknown)?;
        Ok(Self {
            command,
            reply: Mutex::new(reply),
            thread,
            slot: Slot::Empty,
        })
    }

    pub(super) fn submit(
        &mut self,
        object: Object,
        open: impl FnOnce() -> Result<File>,
    ) -> Result<()> {
        let file = match mem::replace(&mut self.slot, Slot::Failed) {
            Slot::Cached(previous, file) if previous == object => file,
            Slot::Cached(_, file) => {
                drop(file);
                open().map_err(|_| OutcomeUnknown)?
            }
            Slot::Empty => open().map_err(|_| OutcomeUnknown)?,
            Slot::Full | Slot::Failed | Slot::Pending(_) => return Err(OutcomeUnknown),
        };
        self.command.send(file).map_err(|_| OutcomeUnknown)?;
        self.slot = Slot::Pending(object);
        Ok(())
    }

    pub(super) fn collect(&mut self, wait: bool) -> Result<()> {
        let object = match self.slot {
            Slot::Empty | Slot::Cached(..) => return Ok(()),
            Slot::Full => return self.full(wait),
            Slot::Failed => return Err(OutcomeUnknown),
            Slot::Pending(object) => object,
        };
        let file = match self.reply.get_mut() {
            Err(_) => None,
            Ok(reply) if wait => reply.recv().ok(),
            Ok(reply) => match reply.try_recv() {
                Ok(file) => Some(file),
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) => None,
            },
        };
        match file {
            Some(Ok(file)) => {
                self.slot = Slot::Cached(object, file);
                Ok(())
            }
            Some(Err(OutputFull)) => self.full(wait),
            _ => {
                self.slot = Slot::Failed;
                Err(OutcomeUnknown)
            }
        }
    }

    fn full(&mut self, drain: bool) -> Result<()> {
        // Only a drain can return responsibility to the original
        // writer. Until then even a read must report the lost batch.
        self.slot = if drain { Slot::Empty } else { Slot::Full };
        Err(OutputFull)
    }

    pub(super) fn close(self) -> Result<()> {
        drop(self.slot);
        drop(self.command);
        self.thread.join().map_err(|_| OutcomeUnknown)
    }
}
