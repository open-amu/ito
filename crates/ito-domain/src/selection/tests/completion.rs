//! Cross-check selected-piece completion against a byte-level oracle that
//! does not use FileSpan, ByteRange or PieceMap.

use super::*;
use Completion::*;

#[test]
fn stale_or_partial_bitmaps_do_not_confirm_the_current_selection() {
    let manifest = content();
    let key = manifest.manifest_id();
    let choice = request(&manifest, &[id(4)]);
    let version = choice.selection_version();
    let ack = choice
        .confirm(&manifest, version, &[false, false, true, false])
        .expect("selected");
    assert_eq!(
        ack.completion(manifest_id(8), version, &[true; 3]),
        Err(ManifestChanged)
    );
    assert_eq!(
        ack.completion(key, version.next().expect("new version"), &[true; 3]),
        Err(SelectionConflict)
    );
    for bits in [&[][..], &[true; 2], &[true; 4]] {
        assert_eq!(
            ack.completion(key, version, bits),
            Err(UnconfirmedSelection)
        );
    }
    for (bits, expected) in [
        ([false, true, true], Incomplete),
        ([true, false, true], Incomplete),
        ([true, true, false], WantedOnly),
        ([true; 3], AllVerified),
    ] {
        assert_eq!(ack.completion(key, version, &bits), Ok(expected));
    }
}

#[test]
fn an_empty_payload_has_no_pieces_and_does_not_complete_its_neighbor() {
    let key = manifest_id(1);
    let manifest = FileManifest::new(key, 4, &[payload(1, 0), payload(2, 1)]).expect("layout");
    let choice = request(&manifest, &[id(1)]);
    let version = choice.selection_version();
    let ack = choice
        .confirm(&manifest, version, &[true, false])
        .expect("selected");
    assert_eq!(
        ack.progress(key, version, &[false]),
        SelectionProgress::new(WantedOnly, 0, 0)
    );
}

#[test]
fn every_small_selection_and_verification_mask_matches_the_actual_bytes() {
    let key = manifest_id(1);
    let files = [id(91), id(4), id(8)];
    // Bit i marks the owner of this byte. Zero denotes padding.
    let owners = [1, 1, 0, 2, 2, 2, 4, 4, 4, 4, 4];
    for width in 1..=owners.len() + 1 {
        let entries = [
            payload(91, 2),
            LayoutEntry::Padding { bytes: 1 },
            payload(4, 3),
            payload(8, 5),
        ];
        let manifest = FileManifest::new(key, width as u64, &entries).expect("layout");
        let pieces = owners.chunks(width).count();
        for mask in 1..8 {
            let wanted: Vec<_> = files
                .iter()
                .copied()
                .enumerate()
                .filter_map(|(i, file)| (mask & (1 << i) != 0).then_some(file))
                .collect();
            let choice = request(&manifest, &wanted);
            let version = choice.selection_version();
            let priorities = [mask & 1 != 0, false, mask & 2 != 0, mask & 4 != 0];
            let ack = choice
                .confirm(&manifest, version, &priorities)
                .expect("exact slots");
            for flags in 0..1 << pieces {
                let bits: Vec<_> = (0..pieces).map(|i| flags & (1 << i) != 0).collect();
                let progress = ack.progress(key, version, &bits).expect("exact bit count");
                let result = progress.completion();
                let mut verified_bytes = 0;
                let mut wanted_bytes = 0;
                for (index, chunk) in owners.chunks(width).enumerate() {
                    if chunk.iter().any(|owner| owner & mask != 0) {
                        wanted_bytes += chunk.len() as u64;
                        if bits[index] {
                            verified_bytes += chunk.len() as u64;
                        }
                    }
                }
                assert_eq!(progress.verified_bytes(), verified_bytes);
                assert_eq!(progress.wanted_bytes(), wanted_bytes);
                let missing = owners
                    .iter()
                    .enumerate()
                    .filter(|(byte, _)| !bits[byte / width]);
                assert_eq!(result.all_verified(), missing.clone().next().is_none());
                assert_eq!(
                    result.wanted_complete(),
                    !missing.into_iter().any(|(_, owner)| owner & mask != 0)
                );
            }
        }
    }
}

#[test]
fn progress_accepts_exactly_the_counts_consistent_with_each_verdict() {
    for verdict in [Incomplete, WantedOnly, AllVerified] {
        for (bytes, wanted) in [(0, 0), (1, 1), (0, 1), (1, 2), (2, 1), (u64::MAX, 0)] {
            let progress = SelectionProgress::new(verdict, bytes, wanted);
            if (verdict == Incomplete && bytes < wanted)
                || (verdict != Incomplete && bytes == wanted)
            {
                let value = progress.expect("consistent");
                assert_eq!(
                    (
                        value.completion(),
                        value.verified_bytes(),
                        value.wanted_bytes()
                    ),
                    (verdict, bytes, wanted)
                );
            } else {
                assert_eq!(progress, Err(InvalidSelection));
            }
        }
    }
}

#[test]
fn the_last_piece_can_end_at_the_maximum_logical_length() -> Result<(), DomainError> {
    let key = manifest_id(1);
    let manifest = FileManifest::new(key, u64::MAX - 1, &[payload(1, u64::MAX)])?;
    let selection = request(&manifest, &[id(1)]);
    let version = selection.selection_version();
    let observed = selection.confirm(&manifest, version, &[true])?;
    assert_eq!(
        observed.progress(key, version, &[false, true]),
        SelectionProgress::new(Incomplete, 1, u64::MAX)
    );
    assert_eq!(selection.total(&[true, true], 0), Ok(u64::MAX));
    assert_eq!(selection.total(&[true, true], 1), Ok(1));
    assert_eq!(selection.total(&[true, true], 3), Err(RangeOverflow));
    assert_eq!(selection.total(&[true], 0), Err(RangeOverflow));
    assert_eq!(selection.logical_bytes(2), Err(RangeOverflow));
    assert_eq!(selection.wanted_pieces(1), Err(RangeOverflow));
    Ok(())
}
