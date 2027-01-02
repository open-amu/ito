//! Offsets include every padding slot, but only real payloads have identities.
//! Metadata volume and the number of simultaneously open files are independent.

use super::*;

#[test]
fn an_ambiguous_or_byte_free_layout_cannot_create_a_manifest() {
    assert!(ManifestId::new(0).is_none());
    assert!(FileId::new(0).is_none());
    assert!(SelectionVersion::new(0).is_none());
    let pad = LayoutEntry::Padding { bytes: 9 };
    for (width, entries) in [
        (4, &[][..]),
        (0, &[payload(1, 1)]),
        (4, &[payload(2, 0), LayoutEntry::Padding { bytes: 0 }]),
        (4, &[LayoutEntry::Padding { bytes: 0 }]),
        (4, &[payload(1, 1), pad, payload(1, 0)]),
    ] {
        assert_eq!(
            FileManifest::new(manifest_id(1), width, entries),
            Err(InvalidManifest)
        );
    }
}

#[test]
fn a_padding_only_layout_can_be_imported_without_inventing_a_file() {
    let key = manifest_id(1);
    let pad = LayoutEntry::Padding { bytes: 9 };
    let parsed = FileManifest::new(key, 4, &[pad]).expect("nonempty stream");
    assert_eq!(parsed.total_bytes(), 9);
    assert_eq!(parsed.entries(), [pad]);
    assert!(Selection::new(&parsed, key, &[]).is_err());
    assert!(Selection::new(&parsed, key, &[id(1)]).is_err());
    let zero = FileManifest::new(key, 4, &[payload(2, 0), pad]).expect("one empty file");
    assert_eq!(zero.file(id(2)).expect("empty").length(), 0);
}

#[test]
fn the_last_representable_offset_is_legal_but_one_more_byte_never_wraps() {
    let key = manifest_id(u64::MAX);
    for last in [payload(8, 1), LayoutEntry::Padding { bytes: 1 }] {
        assert_eq!(
            FileManifest::new(key, 2, &[payload(1, u64::MAX), last]),
            Err(RangeOverflow)
        );
    }
    let full =
        FileManifest::new(key, 2, &[payload(u64::MAX, u64::MAX), payload(1, 0)]).expect("fits");
    assert_eq!(full.piece_count(), 1 << 63);
    assert_eq!(full.file(id(1)).expect("empty file").offset(), u64::MAX);
    assert_eq!(
        full.file(id(u64::MAX)).expect("large file").length(),
        u64::MAX
    );
}

#[test]
fn large_layouts_resolve_stable_ids_without_inheriting_a_file_handle_budget() {
    for count in [255_u64, 256, 257, 1000, 4096, 4097] {
        let entries: Vec<_> = (1..=count).rev().map(|n| payload(n, 2)).collect();
        let files: Vec<_> = (1..=count).map(id).collect();
        let manifest = FileManifest::new(manifest_id(1), 3, &entries).expect("large layout");
        let choice = request(&manifest, &files);
        let priorities = choice.priorities(&manifest).expect("mapped");
        let confirmed = choice
            .confirm(&manifest, choice.selection_version(), &priorities)
            .expect("all enabled");
        assert_eq!(priorities, vec![true; entries.len()]);
        for file in files {
            let span = confirmed.file(file).expect("every file");
            assert_eq!(span.manifest_id(), manifest.manifest_id());
            assert_eq!(span.file_id(), file);
            assert_eq!(span.driver_index() as u64, count - file.get());
            assert_eq!(span.offset(), (count - file.get()) * 2);
        }
    }
}

#[test]
fn a_zero_length_pad_keeps_its_slot_and_never_becomes_a_payload() {
    let key = manifest_id(1);
    let empty = LayoutEntry::Padding { bytes: 0 };
    let entries = [empty, payload(2, 1), empty, payload(4, 9), empty];
    let map = FileManifest::new(key, 4, &entries).expect("empty padding and omitted links");
    assert_eq!(map.entries(), entries);
    assert_eq!(map.total_bytes(), 10);
    assert_eq!(map.file(id(4)).expect("visible").driver_index(), 3);
    assert_eq!(map.file(id(4)).expect("visible").offset(), 1);
    assert!(map.file(id(3)).is_err());
    assert!(Selection::new(&map, key, &[id(3)]).is_err());
}
