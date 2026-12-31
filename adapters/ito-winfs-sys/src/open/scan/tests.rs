//! The scanner must never treat a partial record as one of the dot entries.

use super::Name;

#[test]
fn a_short_or_malformed_name_record_cannot_certify_an_empty_directory() {
    let mut entry = Name {
        length: 4,
        ..Default::default()
    };
    entry.units[..2].fill(u16::from(b'.'));
    let written = std::mem::offset_of!(Name, units) + 4;
    assert!(entry.is_dot(written).expect("two dots"));
    assert!(entry.is_dot(written - 1).is_err());
    assert!(entry.is_dot(size_of::<Name>() + 1).is_err());
    entry.next = 8;
    assert!(entry.is_dot(written).is_err());
    entry.next = 0;
    for length in [0, 1, 3, 512, 514, u32::MAX] {
        entry.length = length;
        assert!(entry.is_dot(size_of::<Name>()).is_err());
    }
    entry.length = 2;
    assert!(entry.is_dot(written).expect("one dot"));
    entry.units[0] = u16::from(b'x');
    assert!(!entry.is_dot(written).expect("regular name"));
}
