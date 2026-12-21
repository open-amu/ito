//! The disk worker must be able to assemble whole pieces for verification
//! without installing a single unselected payload or opening a user path.

use crate::{
    FileManifest, LayoutEntry, ManifestId, Outcome, Selection, Trial, file, verify_selection,
};
use ito_domain::{ByteRange, PieceMap};
use ito_ports::store::StoreFailure;

#[test]
fn a_short_last_piece_received_first_round_trips_with_both_unselected_neighbors() {
    let t = Trial::new();
    let manifest_id = ManifestId::new(55).expect("content");
    let middle = file(7);
    let entries = [(3, 2), (7, 4), (5, 1)].map(|(number, bytes)| LayoutEntry::Payload {
        file_id: file(number),
        bytes,
    });
    let layout = FileManifest::new(manifest_id, 4, &entries).expect("two pieces");
    let choice = Selection::new(&layout, manifest_id, &[middle]).expect("middle only");
    let (_, confirmed) = verify_selection(
        &t.host,
        &t.root,
        &t.driver,
        t.request(2),
        t.input(choice.clone()),
        Ok,
    );
    let Outcome::Selected { enabled } = t.driver.report().outcome else {
        panic!("missing readback");
    };
    let selected = choice
        .confirm(&layout, choice.selection_version(), &enabled)
        .expect("priorities");
    let span = selected.file(middle).expect("selected");
    let mapping =
        PieceMap::new(span, ByteRange::new(0, span.length()).expect("all")).expect("range");
    let slices: Vec<_> = mapping.slices().collect();
    assert_eq!(slices.len(), 2);
    let before = t.db.totals();
    let mut owner = t.driver.writer.borrow_mut();
    let writer = owner.as_mut().expect("bound");
    let expected: [&[u8]; 2] = [b"xyAB", b"CDz"];
    // The two edges occupy their torrent offsets inside the boundary file.
    writer.write_boundary_at(0, 6, b"z").expect("suffix");
    writer.write_boundary_at(0, 0, b"xy").expect("prefix");
    for slice in slices.iter().rev() {
        let piece = expected[slice.piece_index() as usize];
        let part = slice.piece_range();
        writer
            .write_payload_at(
                slice.file_id(),
                slice.file_range().start(),
                &piece[part.start() as usize..part.end() as usize],
            )
            .expect("selected bytes");
    }
    for slice in &slices {
        let index = slice.piece_index() as usize;
        let mut piece = vec![0xff; slice.piece_length() as usize];
        let range = slice.piece_range();
        if index == 0 {
            writer
                .read_boundary_at(0, 0, &mut piece[..2])
                .expect("prefix");
        } else {
            writer
                .read_boundary_at(0, 6, &mut piece[2..])
                .expect("suffix");
        }
        writer
            .read_payload_at(
                middle,
                slice.file_range().start(),
                &mut piece[range.start() as usize..range.end() as usize],
            )
            .expect("read for piece verification");
        assert_eq!(piece, expected[index]);
    }
    for adjacent in [file(3), file(5)] {
        assert_eq!(
            writer.write_payload_at(adjacent, 0, b"!"),
            Err(StoreFailure::Unauthorized)
        );
    }
    drop(owner);
    assert_eq!(t.counts(), (1, 1, 1, 1));
    assert_eq!(t.db.totals(), before);
    assert_eq!(t.snapshot(), confirmed);
    t.driver
        .writer
        .take()
        .expect("owner")
        .close()
        .expect("drain");
}
