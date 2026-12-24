//! Exercise failures through ManagedWrite so even a later successful
//! descriptor audit cannot turn a failed transfer into a valid sample.

use super::{FILE, FileId, ManagedPayload, ManagedWrite, Result, Reused, StoreFailure};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const OTHER: FileId = FileId::new(2).expect("other file");
const DENIED: Result<()> = Err(StoreFailure::Unauthorized);

pub(super) fn verify() {
    replacing_or_reinstalling_closes_both_groups();
    unselected_files_and_boundaries_never_reach_the_writer();
    readback_copies_the_written_bytes_and_failed_reads_clear_the_buffer();
}

fn replacing_or_reinstalling_closes_both_groups() {
    for detach in [false, true] {
        let mut writer = Reused::new(Writer::default());
        let first = Arc::default();
        let second = Arc::default();
        assert_eq!(
            writer.install_payloads(Pins(FILE, Arc::clone(&first))),
            Ok(())
        );
        if detach {
            assert_eq!(writer.detach_payloads(), Ok(()));
        }
        assert_eq!(
            writer.install_payloads(Pins(FILE, Arc::clone(&second))),
            DENIED
        );
        assert!(!writer.has_payloads());
        assert!(first.load(Ordering::SeqCst) && second.load(Ordering::SeqCst));
        assert_eq!(writer.close(), DENIED);
    }
    let mut writer = Reused::new(Writer::default());
    let wrong = Arc::default();
    assert_eq!(
        writer.install_payloads(Pins(OTHER, Arc::clone(&wrong))),
        DENIED
    );
    assert!(wrong.load(Ordering::SeqCst) && !writer.has_payloads());
    assert_eq!(writer.close(), DENIED);
}

fn installed() -> Reused<Writer> {
    let mut writer = Reused::new(Writer::default());
    assert_eq!(writer.install_payloads(Pins(FILE, Arc::default())), Ok(()));
    writer
}

fn unselected_files_and_boundaries_never_reach_the_writer() {
    let mut pending = Reused::new(Writer::default());
    assert_eq!(pending.write_payload_at(FILE, 0, &[1]), DENIED);
    assert_eq!(pending.close(), DENIED);
    for boundary in [false, true] {
        let mut writer = installed();
        let result = if boundary {
            writer.write_boundary_at(0, 0, &[1])
        } else {
            writer.write_payload_at(OTHER, 0, &[1])
        };
        assert_eq!(result, DENIED);
        assert_eq!(writer.close(), DENIED);

        let mut reader = installed();
        let mut destination = [1; 4];
        let result = if boundary {
            reader.read_boundary_at(0, 0, &mut destination)
        } else {
            reader.read_payload_at(OTHER, 0, &mut destination)
        };
        assert_eq!(result, DENIED);
        assert_eq!(destination, [0; 4]);
        assert_eq!(reader.close(), DENIED);
    }
}

fn readback_copies_the_written_bytes_and_failed_reads_clear_the_buffer() {
    let source = vec![37; crate::MIB as usize];
    let mut destination = vec![1; source.len()];
    let offset = 1 << 32;
    for fail_read in [false, true] {
        let mut writer = installed();
        writer.writer.fail_read = fail_read;
        let closed = writer.writer.closed.clone();
        assert_eq!(writer.write_payload_at(FILE, offset, &source), Ok(()));
        let read = writer.read_payload_at(FILE, offset, &mut destination);
        if fail_read {
            assert_eq!(read, Err(StoreFailure::Unavailable));
            assert!(destination.iter().all(|&byte| byte == 0));
            assert_eq!(writer.write_payload_at(FILE, 0, &source), read);
        } else {
            assert_eq!(read, Ok(()));
            assert_eq!(destination, source);
        }
        assert_eq!(writer.flush(), read);
        assert_eq!(writer.detach_payloads(), read);
        assert!(!writer.has_payloads());
        assert_eq!(writer.close(), read);
        assert!(closed.load(Ordering::SeqCst));
    }
}

struct Pins(FileId, Arc<AtomicBool>);

impl ManagedPayload for Pins {
    fn matches(&self, selected: &[FileId]) -> bool {
        selected == [self.0]
    }

    fn close(self) -> Result<()> {
        assert!(!self.1.swap(true, Ordering::SeqCst));
        Ok(())
    }
}

#[derive(Default)]
struct Writer {
    pins: Option<Pins>,
    data: Vec<u8>,
    fail_read: bool,
    closed: Arc<AtomicBool>,
}

impl ManagedWrite for Writer {
    type Payload = Pins;

    fn base_count(&self) -> usize {
        2
    }

    fn has_boundary(&self, index: usize) -> bool {
        index == 0
    }

    fn has_payloads(&self) -> bool {
        self.pins.is_some()
    }

    fn install_payloads(&mut self, pins: Pins) -> Result<()> {
        assert!(self.pins.replace(pins).is_none());
        Ok(())
    }

    fn detach_payloads(&mut self) -> Result<()> {
        self.pins.take().map_or(Ok(()), ManagedPayload::close)
    }

    fn write_payload_at(&mut self, file: FileId, offset: u64, bytes: &[u8]) -> Result<()> {
        assert_eq!((file, offset), (FILE, 0));
        assert!(self.data.is_empty());
        self.data.extend_from_slice(bytes);
        Ok(())
    }

    fn read_payload_at(&mut self, file: FileId, offset: u64, bytes: &mut [u8]) -> Result<()> {
        assert_eq!((file, offset), (FILE, 0));
        bytes.copy_from_slice(&self.data);
        if self.fail_read {
            return Err(StoreFailure::Unavailable);
        }
        Ok(())
    }

    fn read_boundary_at(&mut self, _: usize, _: u64, _: &mut [u8]) -> Result<()> {
        panic!("unexpected boundary read")
    }

    fn write_boundary_at(&mut self, _: usize, _: u64, _: &[u8]) -> Result<()> {
        panic!("unexpected boundary write")
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }

    fn close(mut self) -> Result<()> {
        self.closed.store(true, Ordering::SeqCst);
        self.detach_payloads()
    }
}
