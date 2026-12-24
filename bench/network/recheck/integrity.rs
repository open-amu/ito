//! A crash must never replace or truncate the previously selected
//! objects. Verify their original bytes under exclusive drain custody.

use crate::{LENGTH, Scenario};
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
};

pub(super) fn verify(container: &Path, scenario: Scenario) {
    let mut paths: Vec<_> = fs::read_dir(container)
        .expect("stable container")
        .map(|entry| entry.expect("payload").path())
        .filter(|path| {
            path.file_name()
                .expect("file name")
                .to_string_lossy()
                .starts_with("payload-")
        })
        .collect();
    assert_eq!(paths.len(), 3);
    // Each object has a unique length, even for the two retiring edges.
    let edge = 16384;
    let mut open = |size| {
        let path = paths
            .iter()
            .position(|path| path.metadata().expect("payload length").len() == size)
            .expect("original file");
        File::open(paths.swap_remove(path)).expect("group member")
    };
    let mut files = open(LENGTH / 4 - edge)
        .chain(open(LENGTH / 2))
        .chain(open(LENGTH / 4 + edge));
    let mut bytes = vec![0; scenario.width as usize];
    for piece in 0..scenario.pieces() {
        files.read_exact(&mut bytes).expect("original piece");
        assert!(bytes == block_data(scenario, piece));
    }
}

pub(super) fn block_data(scenario: Scenario, piece: u32) -> Vec<u8> {
    let mut bytes: Vec<_> = (0..=u8::MAX)
        .cycle()
        .take(scenario.width as usize)
        .collect();
    bytes[0] = u8::try_from(piece).expect("piece tag");
    bytes
}
