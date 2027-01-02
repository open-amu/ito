//! A v1 block starts on the piece's own grid. An adjacent piece, even
//! in the same physical file, cannot supply a missing byte of this block.

use ito_domain::{FileId, FileManifest, LayoutEntry, ManifestId, Selection};
use ito_ports::{
    files::routing::{BLOCK, Destination, Routes},
    store::StoreFailure,
};

fn routes(width: u64, payload: u64, padding: u64) -> Routes {
    let id = ManifestId::new(1).expect("manifest");
    let file_id = FileId::new(1).expect("file");
    let mut entries = vec![LayoutEntry::Payload {
        file_id,
        bytes: payload,
    }];
    if padding > 0 {
        entries.push(LayoutEntry::Padding { bytes: padding });
    }
    let manifest = FileManifest::new(id, width, &entries).expect("layout");
    let selection = Selection::new(&manifest, id, &[file_id]).expect("selection");
    Routes::new(&manifest, &selection).expect("routes")
}

#[test]
fn every_piece_starts_a_new_block_and_its_last_block_stops_at_the_next_piece() {
    for width in [1, BLOCK - 1, BLOCK + 1] {
        let tail = width.min(3);
        let routes = routes(width, 2 * width + tail, 0);
        for (start, length) in [(0, width), (width, width), (2 * width, tail)] {
            let end = start + length;
            for offset in (start..end).step_by(BLOCK as usize) {
                let size = (end - offset).min(BLOCK) as usize;
                let data = vec![1; size + 1];
                let block = routes.block(offset, &data[..size]).expect("piece block");
                assert_eq!(block.byte_count(), size);
                let mut slices = block.slices();
                let slice = slices.next().expect("payload");
                assert!(slices.next().is_none());
                assert_eq!(slice.absolute, offset..offset + size as u64);
                assert_eq!(slice.offset, offset);
                assert_eq!(slice.buffer, 0..size);
                for invalid in [&data[..size - 1], data.as_slice()] {
                    assert_eq!(
                        routes.block(offset, invalid).err(),
                        Some(StoreFailure::OutOfRange)
                    );
                }
            }
        }
        assert_eq!(
            routes.request(width - 1, 2).err(),
            Some(StoreFailure::OutOfRange)
        );
    }
}

#[test]
fn an_absolute_block_boundary_inside_a_piece_is_not_an_aligned_write() {
    let width = BLOCK + 1;
    let routes = routes(width, 2 * width, 0);
    let offset = 2 * BLOCK;
    assert_eq!(routes.request(offset, 2).expect("read").byte_count(), 2);
    assert_eq!(
        routes.block(offset, b"xy").err(),
        Some(StoreFailure::OutOfRange)
    );
}

#[test]
fn an_odd_ending_block_may_omit_only_trailing_zeros() {
    let width = BLOCK - 1;
    let routes = routes(width, width + 2, width - 2);
    let transfer = routes.block(width, b"ab").expect("virtual tail");
    assert_eq!(transfer.byte_count(), width as usize);
    let mut slices = transfer.slices();
    assert_eq!(slices.next().expect("data").absolute, width..width + 2);
    let zeros = slices.next().expect("padding");
    assert!(zeros.destination == Destination::Padding);
    assert_eq!(zeros.absolute, width + 2..2 * width);
    assert!(slices.next().is_none());
    assert_eq!(
        routes.block(width, b"a").err(),
        Some(StoreFailure::OutOfRange)
    );
    assert_eq!(
        routes.block(width, b"abc").err(),
        Some(StoreFailure::InvalidPlan)
    );
}
