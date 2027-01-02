//! Truncation must reserve both the collision suffix and the extension
//! without dropping a legal stem or splitting a code point.

use super::*;
use ito_ports::files::MAX_PATH_BYTES;

#[test]
fn a_fitting_stem_keeps_spaces_and_dots_before_the_extension() {
    let room = Room::new("", MAX_PATH_BYTES, MAX_PATH_BYTES, 0).expect("full component");
    for name in ["title .mkv", "title..mkv", "title. .mkv"] {
        assert_eq!(room.fit(name, "").as_deref(), Ok(name));
    }
    assert_eq!(
        room.fit("title .mkv", "(1)").as_deref(),
        Ok("title (1).mkv")
    );
}

#[test]
fn a_suffix_cannot_cut_a_multibyte_stem_or_exceed_either_path_budget() {
    let title = "🎬🎬🎬.mkv";
    for room in [
        Room {
            bytes: 11,
            units: 20,
        },
        Room {
            bytes: 20,
            units: 9,
        },
    ] {
        assert_eq!(room.fit(title, "(1)").as_deref(), Ok("🎬(1).mkv"));
    }
    let room = Room { bytes: 7, units: 7 };
    assert_eq!(room.fit(title, "(12345)"), Err(StoreFailure::OutOfRange));
}
