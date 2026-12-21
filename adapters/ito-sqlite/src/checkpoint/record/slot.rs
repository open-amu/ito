//! The row digest covers the exact bytes that will be decoded, including
//! both the execution context and the driver's checkpoint dialect.

use super::{bitmap, counters, fence};
use crate::{Result, StoreError, checkpoint::columns};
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
    active_counter: Option<[u8; 8]>,
    drained_after_resume: Option<u64>,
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
             driver,context,piece_count,verified,needs_recheck,counters,digest,active_counter,
             drained_after_resume)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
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
                self.digest(),
                self.active_counter,
                self.drained_after_resume,
            ],
        )?;
        if inserted != 1 {
            return Err(StoreError::Corrupt);
        }
        Ok(())
    }

    pub(super) fn encode(
        checkpoint: &Checkpoint,
        context: [u8; 32],
        drained_after_resume: Option<u64>,
    ) -> Self {
        Self {
            serial: checkpoint.serial().get(),
            drained_after_resume,
            driver: checkpoint.format().clone(),
            context,
            piece_count: checkpoint.verified().len(),
            verified: bitmap::encode(checkpoint.verified()),
            needs_recheck: checkpoint.needs_recheck(),
            counters: counters::encode(checkpoint.stats()),
            active_counter: std::num::NonZeroU64::new(checkpoint.stats().active_counter_ms())
                .map(|n| n.get().to_be_bytes()),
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
        if let Some(meter) = self.active_counter {
            hash.update(b"ito/sharing/active");
            hash.update(meter);
        }
        if let Some(watermark) = self.drained_after_resume {
            hash.update(b"ito/sharing/drained");
            hash.update(watermark.to_be_bytes());
        }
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
        let verified = columns::bytes(row, "verified")?;
        if !(1..=MAX_PIECES).contains(&piece_count) || verified.len() != piece_count.div_ceil(8) {
            return Err(StoreError::Corrupt);
        }
        let slot = Self {
            serial: row.get("serial")?,
            active_counter: read_meter(row)?,
            drained_after_resume: row
                .get("drained_after_resume")
                .map_err(|_| StoreError::Corrupt)?,
            driver,
            context: columns::fixed(row, "context")?,
            piece_count,
            verified: verified.to_vec(),
            needs_recheck: columns::flag(row.get("needs_recheck")?)?,
            counters: columns::fixed(row, "counters")?,
        };
        if slot.digest() != columns::bytes(row, "digest")? {
            return Err(StoreError::Corrupt);
        }
        Ok(slot)
    }

    pub(super) fn decode(
        self,
        db: &Connection,
        binding: Binding,
        choice: &Selection,
        expected: [u8; 32],
    ) -> Result<Checkpoint> {
        if self.context != expected {
            return Err(StoreError::StalePlan);
        }
        let active_ms = self.active_counter.map(u64::from_be_bytes).unwrap_or(0);
        let stats = counters::decode(binding, &self.counters)?
            .rebuild_meter(active_ms)
            .map_err(|_| StoreError::Corrupt)?;
        let capture = Capture {
            format: self.driver,
            verified: bitmap::decode(self.piece_count, &self.verified)?,
            downloaded_bytes: stats.last_sample().downloaded_bytes,
            uploaded_bytes: stats.last_sample().uploaded_bytes,
            active_ms,
            needs_recheck: self.needs_recheck,
        };
        Checkpoint::new(
            CheckpointSerial::new(self.serial).ok_or(StoreError::Corrupt)?,
            binding,
            choice.clone(),
            capture,
            fence::rebuild(db, self.serial, self.drained_after_resume, stats)?,
        )
        .map_err(|_| StoreError::Corrupt)
    }
}

// NULL preserves the original digest of every pre-meter row. An explicit
// all-zero blob is a second encoding of zero and cannot be admitted.
fn read_meter(row: &Row<'_>) -> Result<Option<[u8; 8]>> {
    match row.get_ref("active_counter")? {
        rusqlite::types::ValueRef::Null => Ok(None),
        rusqlite::types::ValueRef::Blob(bytes) if bytes != [0; 8] => {
            bytes.try_into().map(Some).map_err(|_| StoreError::Corrupt)
        }
        _ => Err(StoreError::Corrupt),
    }
}
