//! Refuse one kind of native ticket at the chosen installation count.
//! The initial flush, original pause and later change are distinct.

use super::{FileId, ManagedPayload, ManagedWrite, StoreFailure};
use ito_ports::files::{GroupClosure, PayloadExchange};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

type Result<T> = std::result::Result<T, StoreFailure>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ticket {
    Read(u64),
    Write,
    Flush,
    Checkpoint,
    Exchange,
}

#[derive(Default)]
pub(super) struct Gate {
    pub(super) writes: AtomicUsize,
    pub(super) reads: AtomicUsize,
    pub(super) flushes: AtomicUsize,
    pub(super) lengths: AtomicUsize,
    pub(super) prepared: AtomicBool,
    denials: AtomicUsize,
    audits: AtomicUsize,
    restored: AtomicUsize,
    installs: AtomicUsize,
    open: AtomicBool,
    retiring: AtomicBool,
}

impl Gate {
    pub(super) fn new(installs: usize) -> Self {
        Self {
            installs: AtomicUsize::new(installs),
            ..Self::default()
        }
    }

    pub(super) fn hold_pause(&self) {
        self.installs.store(1, Ordering::Release);
    }

    fn expected_installs(&self) -> usize {
        self.installs.load(Ordering::Acquire)
    }

    pub(super) fn denials(&self) -> usize {
        self.denials.load(Ordering::Acquire)
    }

    pub(super) fn audits(&self) -> usize {
        self.audits.load(Ordering::Acquire)
    }

    pub(super) fn release(&self) {
        self.open.store(true, Ordering::Release);
    }

    pub(super) fn restored(&self) -> usize {
        self.restored.load(Ordering::Acquire)
    }

    pub(super) fn retiring(&self) -> bool {
        self.retiring.load(Ordering::Acquire)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fault {
    Ticket(Ticket, StoreFailure),
    IntactPins(Ticket, StoreFailure),
    ForeignRoot(Ticket),
    WriteThenRead,
    ShortRead,
    DisplacedDuringRetry,
    RestoredDuringAudit,
    DeniedDuringAudit,
    LeaseDuringSync(Ticket, StoreFailure),
    Sync,
    Close,
    Empty,
}

impl Fault {
    fn ticket(self, denials: usize) -> Ticket {
        match self {
            Self::Ticket(ticket, _)
            | Self::IntactPins(ticket, _)
            | Self::ForeignRoot(ticket)
            | Self::LeaseDuringSync(ticket, _) => ticket,
            Self::ShortRead
            | Self::DisplacedDuringRetry
            | Self::RestoredDuringAudit
            | Self::DeniedDuringAudit => Ticket::Read(0),
            Self::WriteThenRead if denials > 0 => Ticket::Read(0),
            Self::Empty | Self::WriteThenRead | Self::Sync | Self::Close => Ticket::Write,
        }
    }

    pub(super) fn cause(self) -> StoreFailure {
        match self {
            Self::Ticket(_, cause) | Self::IntactPins(_, cause) => cause,
            Self::ShortRead
            | Self::DisplacedDuringRetry
            | Self::RestoredDuringAudit
            | Self::DeniedDuringAudit => StoreFailure::Unavailable,
            Self::ForeignRoot(_)
            | Self::WriteThenRead
            | Self::LeaseDuringSync(..)
            | Self::Sync
            | Self::Close
            | Self::Empty => StoreFailure::Unauthorized,
        }
    }
}

pub(super) struct Pins;

impl ManagedPayload for Pins {
    fn matches(&self, files: &[FileId]) -> bool {
        files == [FileId::new(1).expect("only payload")]
    }

    fn close(self) -> Result<()> {
        Ok(())
    }
}

pub(super) struct Writer {
    fault: Fault,
    piece: Arc<[u8]>,
    gate: Arc<Gate>,
    group: Option<Pins>,
    installs: usize,
    written: usize,
    read: usize,
}

impl Writer {
    pub(super) fn new(fault: Fault, piece: Arc<[u8]>, gate: Arc<Gate>) -> Self {
        Self {
            fault,
            piece,
            gate,
            group: None,
            installs: 0,
            written: 0,
            read: 0,
        }
    }

    fn check(&self, ticket: Ticket) -> Result<()> {
        if self.installs + usize::from(ticket == Ticket::Exchange) != self.gate.expected_installs()
            || ticket != self.fault.ticket(self.gate.denials())
        {
            return Ok(());
        }
        if self.gate.open.load(Ordering::Acquire) {
            self.gate.restored.fetch_add(1, Ordering::Release);
            return Ok(());
        }
        let prior = self.gate.denials.fetch_add(1, Ordering::Release);
        if self.fault == Fault::DeniedDuringAudit && prior > 0 {
            return Err(StoreFailure::Unauthorized);
        }
        Err(self.fault.cause())
    }
}

impl ManagedWrite for Writer {
    type Payload = Pins;

    fn base_count(&self) -> usize {
        1
    }
    fn has_boundary(&self, index: usize) -> bool {
        index == 0
    }
    fn has_payloads(&self) -> bool {
        self.group.is_some()
    }

    fn is_lease_pending(&self) -> bool {
        matches!(self.fault, Fault::ForeignRoot(_))
            && self.gate.denials() > 0
            && !self.gate.open.load(Ordering::Acquire)
    }

    fn check_pins(&self) -> Result<()> {
        if self.gate.denials() == 0 && self.fault != Fault::Empty {
            return Ok(());
        }
        self.gate.audits.fetch_add(1, Ordering::Release);
        match self.fault {
            Fault::Empty if !self.gate.open.load(Ordering::Acquire) => {
                Err(StoreFailure::Unavailable)
            }
            Fault::Empty => Ok(()),
            Fault::Ticket(_, cause) if !self.gate.open.load(Ordering::Acquire) => Err(cause),
            Fault::RestoredDuringAudit => {
                self.gate.release();
                Ok(())
            }
            Fault::DeniedDuringAudit if !self.gate.open.load(Ordering::Acquire) => {
                Err(StoreFailure::Unauthorized)
            }
            Fault::DisplacedDuringRetry if self.gate.denials() == 1 => Ok(()),
            Fault::DisplacedDuringRetry if !self.gate.open.load(Ordering::Acquire) => {
                Err(StoreFailure::Unauthorized)
            }
            Fault::ForeignRoot(_) if self.is_lease_pending() => Err(StoreFailure::Unauthorized),
            Fault::LeaseDuringSync(_, cause) if !self.gate.open.load(Ordering::Acquire) => {
                Err(cause)
            }
            Fault::Ticket(..)
            | Fault::IntactPins(..)
            | Fault::DeniedDuringAudit
            | Fault::ForeignRoot(_)
            | Fault::LeaseDuringSync(..)
            | Fault::ShortRead
            | Fault::DisplacedDuringRetry
            | Fault::WriteThenRead
            | Fault::Sync
            | Fault::Close => Ok(()),
        }
    }

    fn prepare_exchange(&mut self, pins: Pins) -> Result<PayloadExchange<'_, Pins>> {
        if self.gate.prepared.load(Ordering::Acquire) {
            return Ok(PayloadExchange::Ready(Box::new(move || {
                self.install_payloads(pins).expect("prepared exchange");
            })));
        }
        match self.check(Ticket::Exchange) {
            Ok(()) => Ok(PayloadExchange::Direct(pins)),
            Err(StoreFailure::OutputFull) => Ok(PayloadExchange::WaitingForSpace(pins)),
            Err(error) => Err(error),
        }
    }

    fn install_payloads(&mut self, pins: Pins) -> Result<()> {
        self.detach_payloads()?;
        self.group = Some(pins);
        self.installs += 1;
        self.written = 0;
        self.read = 0;
        Ok(())
    }

    fn detach_payloads(&mut self) -> Result<()> {
        self.group.take().map_or(Ok(()), ManagedPayload::close)
    }

    fn payload_length(&self, _: FileId) -> Result<Option<u64>> {
        self.gate.lengths.fetch_add(1, Ordering::Release);
        Ok((self.fault == Fault::Empty).then_some(0))
    }

    fn read_payload_at(&mut self, _: FileId, offset: u64, bytes: &mut [u8]) -> Result<()> {
        self.gate.reads.fetch_add(1, Ordering::Release);
        // The retained read precedes all writes to the new picker. The
        // native hash reads must then cover the piece exactly once.
        if self.written != 0 {
            assert_eq!(self.written, self.piece.len());
            assert_eq!(offset, self.read as u64);
            self.check(Ticket::Read(offset))
                .inspect_err(|_| bytes.fill(0))?;
            self.read += bytes.len();
        } else if self.installs == 1 {
            // Before the initial picker's first write only restart can
            // read candidate bytes. Later installations stage their own.
            self.check(Ticket::Read(offset))?;
        }
        bytes.copy_from_slice(&self.piece[offset as usize..][..bytes.len()]);
        Ok(())
    }

    fn write_payload_at(&mut self, _: FileId, offset: u64, bytes: &[u8]) -> Result<()> {
        self.gate.writes.fetch_add(1, Ordering::Release);
        assert_eq!(offset, self.written as u64);
        assert_eq!(bytes, &self.piece[self.written..][..bytes.len()]);
        self.check(Ticket::Write)?;
        self.written += bytes.len();
        Ok(())
    }

    fn read_boundary_at(&mut self, _: usize, _: u64, _: &mut [u8]) -> Result<()> {
        unreachable!()
    }
    fn write_boundary_at(&mut self, _: usize, _: u64, _: &[u8]) -> Result<()> {
        unreachable!()
    }
    fn sync_pins(&mut self) -> Result<()> {
        if self.fault == Fault::Sync && self.gate.denials() != 0 {
            return Err(StoreFailure::OutcomeUnknown);
        }
        if matches!(self.fault, Fault::LeaseDuringSync(..)) && self.gate.denials() != 0 {
            return self.check_pins();
        }
        // After a denied data request the final lease check fails too.
        if self.is_lease_pending() && self.fault != Fault::ForeignRoot(Ticket::Flush) {
            return Err(StoreFailure::Unauthorized);
        }
        self.check(Ticket::Flush)
    }
    fn flush(&mut self) -> Result<()> {
        self.gate.flushes.fetch_add(1, Ordering::Release);
        self.check(Ticket::Checkpoint)
    }
    fn try_close_for_retirement(self) -> Result<GroupClosure<Self>> {
        // A cancelled ticket no longer owns the native worker. The
        // writer still needs the root before it can prove closure.
        if self.is_lease_pending()
            || (matches!(
                self.fault,
                Fault::Ticket(_, StoreFailure::Unavailable | StoreFailure::Busy)
                    | Fault::LeaseDuringSync(..)
            ) && self.check_pins().is_err())
        {
            self.gate.retiring.store(true, Ordering::Release);
            return Ok(GroupClosure::Pending(self));
        }
        self.close_for_retirement().map(GroupClosure::Closed)
    }
    fn close(self) -> Result<()> {
        assert_eq!(self.installs, self.gate.expected_installs());
        assert!(!self.has_payloads());
        if self.fault == Fault::Close {
            return Err(StoreFailure::OutcomeUnknown);
        }
        Ok(())
    }
}
