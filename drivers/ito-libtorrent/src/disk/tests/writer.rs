//! A sparse recording writer exposes accidental reads of holes, retains
//! partial writes on failure and accepts only the installed payload IDs.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum File {
    Payload(u64),
    Boundary,
}

pub(super) struct Pins {
    selected: Vec<FileId>,
    pub(super) closed: Arc<AtomicBool>,
}

impl Pins {
    pub(super) fn for_selection(selection: &Selection) -> Self {
        Self {
            selected: selection.files().to_vec(),
            closed: Arc::default(),
        }
    }
}

impl ManagedPayload for Pins {
    fn matches(&self, selected: &[FileId]) -> bool {
        self.selected == selected
    }

    fn close(self) -> Result<()> {
        self.closed.store(true, Ordering::SeqCst);
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Writer {
    pub(super) base_count: usize,
    pub(super) installed: Option<Pins>,
    pub(super) closed: Arc<AtomicBool>,
    pub(super) detached_before_close: Arc<AtomicBool>,
    pub(super) writes: Vec<(File, u64, Vec<u8>)>,
    pub(super) reads: Vec<(File, u64, usize)>,
    pub(super) lengths: Vec<(File, u64)>,
    pub(super) fail_length: Option<File>,
    pub(super) invalidated: Vec<File>,
    pub(super) fail_write: Option<File>,
    pub(super) fail_read: Option<File>,
    pub(super) denied_read: Option<File>,
    pub(super) root: Root,
    pub(super) busy_stamp: Option<File>,
    pub(super) fail_install: bool,
    pub(super) fail_detach: bool,
    pub(super) fail_flush: bool,
    pub(super) flushes: usize,
}

#[derive(Default)]
pub(super) enum Root {
    #[default]
    Unchecked,
    Missing,
    Foreign,
    Returning,
    Available,
}

impl Writer {
    pub(super) fn new() -> Self {
        Self {
            base_count: 2,
            ..Self::default()
        }
    }

    fn selected(&self, file_id: FileId) -> File {
        assert!(
            self.installed
                .as_ref()
                .expect("installed")
                .selected
                .contains(&file_id)
        );
        File::Payload(file_id.get())
    }

    fn length(&self, file: File) -> Result<Option<u64>> {
        if self.fail_length == Some(file) {
            return Err(StoreFailure::Unavailable);
        }
        Ok(self
            .lengths
            .iter()
            .find_map(|&(target, length)| (target == file).then_some(length)))
    }

    fn write(&mut self, file: File, offset: u64, bytes: &[u8]) -> Result<()> {
        assert!(!bytes.is_empty());
        if self.fail_write == Some(file) {
            self.writes.push((file, offset, bytes[..1].to_vec()));
            return Err(StoreFailure::OutcomeUnknown);
        }
        self.writes.push((file, offset, bytes.to_vec()));
        Ok(())
    }

    fn read(&mut self, file: File, offset: u64, bytes: &mut [u8]) -> Result<()> {
        assert!(!bytes.is_empty());
        self.reads.push((file, offset, bytes.len()));
        bytes.fill(0xe5);
        if matches!(self.root, Root::Returning) {
            self.root = Root::Available;
            return Err(StoreFailure::Unavailable);
        }
        if self.busy_stamp == Some(file) {
            return Err(StoreFailure::Busy);
        }
        if self.denied_read == Some(file) {
            return Err(StoreFailure::Unauthorized);
        }
        if self.fail_read == Some(file) {
            return Err(StoreFailure::Unavailable);
        }
        let end = offset.checked_add(bytes.len() as u64).expect("read end");
        for (target, start, data) in &self.writes {
            if *target != file {
                continue;
            }
            let first = offset.max(*start);
            let last = end.min(start.checked_add(data.len() as u64).expect("written end"));
            if first < last {
                bytes[(first - offset) as usize..(last - offset) as usize]
                    .copy_from_slice(&data[(first - start) as usize..(last - start) as usize]);
            }
        }
        Ok(())
    }
}

impl ManagedWrite for Writer {
    type Payload = Pins;

    fn check_pins(&self) -> Result<()> {
        match self.root {
            Root::Unchecked | Root::Foreign => Err(StoreFailure::Unauthorized),
            Root::Missing | Root::Returning => Err(StoreFailure::Unavailable),
            Root::Available => Ok(()),
        }
    }

    fn is_lease_pending(&self) -> bool {
        matches!(self.root, Root::Foreign | Root::Missing)
    }

    fn base_count(&self) -> usize {
        self.base_count
    }

    fn has_boundary(&self, index: usize) -> bool {
        index == EDGE
    }

    fn has_payloads(&self) -> bool {
        self.installed.is_some()
    }

    fn install_payloads(&mut self, pins: Pins) -> Result<()> {
        self.detach_payloads()?;
        if self.fail_install {
            pins.close()?;
            return Err(StoreFailure::Unauthorized);
        }
        self.installed = Some(pins);
        Ok(())
    }

    fn detach_payloads(&mut self) -> Result<()> {
        if let Some(pins) = self.installed.take() {
            pins.close()?;
            if self.fail_detach {
                return Err(StoreFailure::Unavailable);
            }
        }
        Ok(())
    }

    fn invalidate_payload_audit(&mut self, file_id: FileId) {
        self.invalidated.push(self.selected(file_id));
    }

    fn invalidate_boundary_audit(&mut self, index: usize) {
        assert_eq!(index, EDGE);
        self.invalidated.push(File::Boundary);
    }

    fn payload_length(&self, file_id: FileId) -> Result<Option<u64>> {
        self.length(self.selected(file_id))
    }

    fn boundary_length(&self, index: usize) -> Result<Option<u64>> {
        assert_eq!(index, EDGE);
        self.length(File::Boundary)
    }

    fn read_payload_at(&mut self, file_id: FileId, offset: u64, bytes: &mut [u8]) -> Result<()> {
        self.read(self.selected(file_id), offset, bytes)
    }

    fn write_payload_at(&mut self, file_id: FileId, offset: u64, bytes: &[u8]) -> Result<()> {
        self.write(self.selected(file_id), offset, bytes)
    }

    fn read_boundary_at(&mut self, index: usize, offset: u64, bytes: &mut [u8]) -> Result<()> {
        assert_eq!(index, EDGE);
        self.read(File::Boundary, offset, bytes)
    }

    fn write_boundary_at(&mut self, index: usize, offset: u64, bytes: &[u8]) -> Result<()> {
        assert_eq!(index, EDGE);
        self.write(File::Boundary, offset, bytes)
    }

    fn flush(&mut self) -> Result<()> {
        self.flushes += 1;
        if self.busy_stamp.is_some() {
            return Err(StoreFailure::Busy);
        }
        if self.fail_flush {
            Err(StoreFailure::OutcomeUnknown)
        } else {
            Ok(())
        }
    }

    fn close(mut self) -> Result<()> {
        self.detached_before_close
            .store(self.installed.is_none(), Ordering::SeqCst);
        self.closed.store(true, Ordering::SeqCst);
        self.detach_payloads()?;
        self.flush()
    }
}
