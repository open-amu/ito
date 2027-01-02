//! The disk contract is independent of native callbacks. Observe physical
//! transfers and pin lifetimes as well as bytes returned to the caller.

mod barriers;
mod checkpoint;
mod length;
mod limits;
mod odd;
mod reselection;
mod transfers;
mod writer;

use super::*;
use ito_domain::{FileId, LayoutEntry, ManifestId};
use writer::{File, Pins, Writer};

const SIZE: usize = BLOCK as usize;
const EDGE: usize = 1;

fn file_id(number: u64) -> FileId {
    FileId::new(number).expect("positive file ID")
}

fn payload(number: u64, bytes: u64) -> LayoutEntry {
    LayoutEntry::Payload {
        file_id: file_id(number),
        bytes,
    }
}

fn padding(bytes: u64) -> LayoutEntry {
    LayoutEntry::Padding { bytes }
}

fn layout(piece_length: u64, entries: &[LayoutEntry]) -> FileManifest {
    FileManifest::new(
        ManifestId::new(5).expect("manifest ID"),
        piece_length,
        entries,
    )
    .expect("layout")
}

fn choice(manifest: &FileManifest, selected: &[u64]) -> Selection {
    let files = selected.iter().copied().map(file_id).collect::<Vec<_>>();
    Selection::new(manifest, manifest.manifest_id(), &files).expect("selection")
}

fn installed(piece_length: u64, entries: &[LayoutEntry], selected: &[u64]) -> ManagedDisk<Writer> {
    let manifest = layout(piece_length, entries);
    let selection = choice(&manifest, selected);
    let mut disk = ManagedDisk::new(Writer::new(), &manifest, EDGE).expect("disk");
    disk.install(&selection, Pins::for_selection(&selection))
        .expect("authorized");
    disk
}

fn denied(disk: &mut ManagedDisk<Writer>, offset: u64, count: usize, error: StoreFailure) {
    let mut bytes = vec![0xad; count];
    let calls = disk.writer.reads.len();
    assert_eq!(disk.read(offset, &mut bytes), Err(error));
    assert_eq!(bytes, vec![0; count]);
    assert_eq!(disk.writer.reads.len(), calls);
}

// Most recording writer tests complete in one turn.
impl ManagedDisk<Writer> {
    fn stage_verified(&mut self, piece: u32, selection: &Selection) -> Result<bool> {
        match self.try_stage_verified(piece, selection)? {
            std::task::Poll::Ready(saved) => Ok(saved),
            std::task::Poll::Pending => panic!("unexpected staging delay"),
        }
    }

    fn read_staged(&mut self, piece: u32) -> Result<Vec<u8>> {
        match self.try_read_staged(piece)? {
            std::task::Poll::Ready(bytes) => Ok(bytes),
            std::task::Poll::Pending => panic!("unexpected recheck delay"),
        }
    }

    fn install(&mut self, selection: &Selection, pins: Pins) -> Result<()> {
        let result = self.try_install(selection, pins)?;
        assert!(matches!(result, PayloadInstallation::Installed));
        Ok(())
    }

    fn reinstall(&mut self, selection: &Selection, pins: Pins) -> Result<()> {
        let result = self.try_reinstall(selection, pins)?;
        assert!(matches!(result, PayloadInstallation::Installed));
        Ok(())
    }

    fn close(self) -> Result<ito_ports::files::ClosedGroup> {
        match self.try_close()? {
            ito_ports::files::GroupClosure::Closed(group) => Ok(group),
            ito_ports::files::GroupClosure::Pending(_) => Err(StoreFailure::Unavailable),
        }
    }
}
