//! The row digest covers the exact bytes that will be decoded, including
//! both the execution context and the driver's checkpoint dialect.

use super::{bitmap, counters};
use crate::{Result, StoreError};
use ito_domain::{Binding, CheckpointSerial, Selection};
use ito_ports::checkpoint::{Capture, Checkpoint, DriverFormat, MAX_PIECES};
use ito_ports::store::History;
use rusqlite::{Connection, Row, params};
use sha2::{Digest, Sha256};

const FORMAT_VERSION: u64 = 1;

pub(super) struct Slot {
    serial: u64,
    driver: DriverFormat,
    context: [u8; 32],
    piece_count: usize,
    verified: Vec<u8>,
    needs_recheck: bool,
    counters: [u8; 49],
}

impl Slot {
    pub(super) fn serial(&self) -> u64 {
        self.serial
    }

    pub(super) fn insert(
        &self,
        db: &Connection,
        history: History,
        checkpoint: &Checkpoint,
    ) -> Result<()> {
        let binding = checkpoint.binding();
        let inserted = db.execute(
            "INSERT INTO checkpoints
            (execution_id,serial,issued_epoch,binding_id,selection_version,format_version,
             driver,context,piece_count,verified,needs_recheck,counters,digest)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
            params![
                binding.attempt.execution.id.get(),
                self.serial,
                history.epoch.get(),
                binding.id.get(),
                checkpoint.selection().selection_version().get(),
                FORMAT_VERSION,
                self.driver.as_str(),
                self.context,
                self.piece_count,
                self.verified,
                self.needs_recheck,
                &self.counters[..],
                self.digest()
            ],
        )?;
        if inserted != 1 {
            return Err(StoreError::Corrupt);
        }
        Ok(())
    }

    pub(super) fn encode(checkpoint: &Checkpoint, context: [u8; 32]) -> Self {
        Self {
            serial: checkpoint.serial().get(),
            driver: checkpoint.format().clone(),
            context,
            piece_count: checkpoint.verified().len(),
            verified: bitmap::encode(checkpoint.verified()),
            needs_recheck: checkpoint.needs_recheck(),
            counters: counters::encode(checkpoint.stats()),
        }
    }

    fn digest(&self) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(b"ito/checkpoint/slot");
        hash.update(FORMAT_VERSION.to_be_bytes());
        let driver = self.driver.as_str().as_bytes();
        hash.update((driver.len() as u64).to_be_bytes());
        hash.update(driver);
        hash.update(self.serial.to_be_bytes());
        hash.update(self.context);
        hash.update((self.piece_count as u64).to_be_bytes());
        hash.update([u8::from(self.needs_recheck)]);
        hash.update(self.counters);
        hash.update(&self.verified);
        hash.finalize().into()
    }

    pub(super) fn read(row: &Row<'_>) -> Result<Self> {
        if row.get::<_, u64>("format_version")? != FORMAT_VERSION {
            return Err(StoreError::Corrupt);
        }
        let driver = row
            .get_ref("driver")?
            .as_str()
            .map_err(|_| StoreError::Corrupt)?;
        let driver = DriverFormat::new(driver).ok_or(StoreError::Corrupt)?;
        let piece_count: usize = row.get("piece_count")?;
        let verified = blob(row, "verified")?;
        if !(1..=MAX_PIECES).contains(&piece_count) || verified.len() != piece_count.div_ceil(8) {
            return Err(StoreError::Corrupt);
        }
        let slot = Self {
            serial: row.get("serial")?,
            driver,
            context: blob(row, "context")?
                .try_into()
                .map_err(|_| StoreError::Corrupt)?,
            piece_count,
            verified: verified.to_vec(),
            needs_recheck: match row.get::<_, u8>("needs_recheck")? {
                0 => false,
                1 => true,
                _ => return Err(StoreError::Corrupt),
            },
            counters: blob(row, "counters")?
                .try_into()
                .map_err(|_| StoreError::Corrupt)?,
        };
        if slot.digest() != blob(row, "digest")? {
            return Err(StoreError::Corrupt);
        }
        Ok(slot)
    }

    pub(super) fn decode(
        self,
        binding: Binding,
        choice: &Selection,
        expected: [u8; 32],
    ) -> Result<Checkpoint> {
        if self.context != expected {
            return Err(StoreError::StalePlan);
        }
        let stats = counters::decode(binding, &self.counters)?;
        let capture = Capture {
            format: self.driver,
            verified: bitmap::decode(self.piece_count, &self.verified)?,
            downloaded_bytes: stats.last_sample().downloaded_bytes,
            needs_recheck: self.needs_recheck,
        };
        Checkpoint::new(
            CheckpointSerial::new(self.serial).ok_or(StoreError::Corrupt)?,
            binding,
            choice.clone(),
            capture,
            stats,
        )
        .map_err(|_| StoreError::Corrupt)
    }
}

fn blob<'a>(row: &'a Row<'_>, name: &str) -> Result<&'a [u8]> {
    row.get_ref(name)?
        .as_blob()
        .map_err(|_| StoreError::Corrupt)
}
