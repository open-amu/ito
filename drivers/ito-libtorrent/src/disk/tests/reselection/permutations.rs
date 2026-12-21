//! Every pair of nonempty file subsets must preserve precisely the pieces
//! they share, even when immediately switching back to stale physical pins.

use super::*;

// Each piece straddles two payloads. The final piece is short.
const FILES: [u64; 4] = [4, 2, 1, 3];
const SPANS: [u8; 3] = [0b0011, 0b0110, 0b1100];

fn targets(mask: u8) -> Vec<u64> {
    FILES
        .iter()
        .enumerate()
        .filter_map(|(index, &file)| (mask & (1 << index) != 0).then_some(file))
        .collect()
}

fn bytes(piece: usize, pass: u8) -> Vec<u8> {
    let width = if piece == 2 { 13 } else { SIZE };
    (0..width)
        .map(|offset| ((offset + piece) % 127) as u8 + pass)
        .collect()
}

fn switch(disk: &mut ManagedDisk<Writer>, previous: u8, next: u8, pass: u8) {
    let selection = choice(&disk.manifest, &targets(next));
    disk.begin_reselection(&selection).expect("fence");
    let mut candidates = Vec::new();
    let mut from = 0;
    for (piece, &span) in SPANS.iter().enumerate() {
        if previous & span == 0 {
            continue;
        }
        let index = piece as u32;
        assert_eq!(disk.next_candidate(from), Some(index));
        from = index + 1;
        let eligible = next & span != 0;
        assert_eq!(disk.stage_verified(index, &selection), Ok(eligible));
        if eligible {
            candidates.push(index);
        }
    }
    assert_eq!(disk.next_candidate(from), None);
    disk.reinstall(&selection, Pins::for_selection(&selection))
        .expect("install");
    for index in candidates {
        assert_eq!(disk.next_staged(), Some(index));
        let input = disk.read_staged(index).expect("candidate");
        assert_eq!(input, bytes(index as usize, pass));
        disk.write(u64::from(index) * BLOCK, &input)
            .expect("replay");
    }
    assert_eq!(disk.next_staged(), None);
    for (piece, &span) in SPANS.iter().enumerate() {
        let offset = piece as u64 * BLOCK;
        if next & span == 0 {
            denied(disk, offset, 1, StoreFailure::Unauthorized);
            continue;
        }
        if previous & span == 0 {
            denied(disk, offset, 1, StoreFailure::Unavailable);
        } else {
            let expected = bytes(piece, pass);
            let mut actual = vec![0; expected.len()];
            disk.read(offset, &mut actual).expect("native hash input");
            assert_eq!(actual, expected);
        }
        // A later pass must never reuse the stale bytes left on the
        // previous physical route by an earlier pass.
        disk.write(offset, &bytes(piece, pass + 1))
            .expect("next input");
    }
}

#[test]
fn every_forward_and_reverse_change_uses_the_last_written_route_for_each_piece() {
    let entries = [
        payload(FILES[0], 3),
        payload(FILES[1], BLOCK),
        payload(FILES[2], BLOCK + 3),
        payload(FILES[3], 7),
    ];
    for first in 1..16 {
        for second in 1..16 {
            if first == second {
                continue;
            }
            let mut disk = installed(BLOCK, &entries, &targets(first));
            for (piece, &span) in SPANS.iter().enumerate() {
                if first & span != 0 {
                    disk.write(piece as u64 * BLOCK, &bytes(piece, 1))
                        .expect("first input");
                }
            }
            switch(&mut disk, first, second, 1);
            switch(&mut disk, second, first, 2);
            disk.close().expect("release");
        }
    }
}
