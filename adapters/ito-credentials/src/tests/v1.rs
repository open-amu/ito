//! Version 1 compatibility fixture produced independently with Python HMAC
//! and libsodium XChaCha20-Poly1305. Only public test keys are used.

use super::*;
use SourceKind::*;

#[test]
fn a_v1_attachment_from_an_independent_encoder_still_verifies_after_rotation() {
    let keys = Keys::default();
    let vault = Vault::new(&keys, OWNER.profile, NEXT);
    let tag = [
        54, 37, 45, 68, 116, 122, 181, 71, 231, 235, 114, 56, 180, 39, 144, 209, 83, 75, 87, 22, 1,
        224, 109, 199, 17, 42, 35, 248, 90, 188, 27, 230,
    ];
    let mut list = SourceList::new();
    let mut rows = Vec::new();
    list.push(Tracker, 1, "https://announce.invalid/fixture?opaque=%2f")
        .expect("url");
    rows.push(
        SealedEntry::new(
            Tracker,
            1,
            vec![
                1, 0, 0, 0, 0, 0, 0, 0, 1, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
                17, 18, 19, 20, 21, 22, 23, 24, 49, 111, 103, 126, 140, 8, 121, 199, 48, 99, 181,
                144, 203, 253, 144, 168, 13, 70, 252, 245, 108, 113, 163, 202, 152, 37, 247, 223,
                97, 1, 252, 173, 185, 172, 127, 249, 159, 47, 60, 120, 217, 28, 20, 85, 64, 30,
                150, 197, 110, 156, 173, 136, 33, 101, 72, 104, 88, 95, 91,
            ],
        )
        .expect("sealed"),
    );
    list.push(WebSeed, 0, "https://seed.invalid/media/")
        .expect("url");
    rows.push(
        SealedEntry::new(
            WebSeed,
            0,
            vec![
                1, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17,
                18, 19, 20, 21, 22, 23, 24, 25, 64, 223, 238, 29, 0, 52, 25, 230, 56, 169, 36, 114,
                148, 120, 11, 244, 98, 242, 12, 18, 191, 13, 70, 101, 11, 168, 103, 133, 23, 97,
                201, 211, 35, 149, 112, 121, 100, 81, 6, 169, 12, 201, 101,
            ],
        )
        .expect("sealed"),
    );
    list.push(HttpSeed, 0, "http://media.invalid/")
        .expect("url");
    rows.push(
        SealedEntry::new(
            HttpSeed,
            0,
            vec![
                1, 0, 0, 0, 0, 0, 0, 0, 1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
                19, 20, 21, 22, 23, 24, 25, 26, 127, 166, 192, 211, 164, 110, 200, 50, 183, 43,
                218, 107, 59, 213, 114, 34, 125, 170, 119, 102, 109, 145, 143, 13, 1, 47, 107, 0,
                187, 59, 247, 88, 113, 110, 27, 152, 226,
            ],
        )
        .expect("sealed"),
    );
    list.push(ExplicitPeer, 0, "192.0.2.1:4000").expect("url");
    rows.push(
        SealedEntry::new(
            ExplicitPeer,
            0,
            vec![
                1, 0, 0, 0, 0, 0, 0, 0, 1, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
                19, 20, 21, 22, 23, 24, 25, 26, 27, 168, 230, 51, 2, 86, 180, 8, 112, 187, 45, 87,
                104, 128, 10, 195, 211, 21, 220, 2, 39, 203, 111, 155, 84, 9, 241, 100, 225, 133,
                112,
            ],
        )
        .expect("sealed"),
    );
    assert!(vault.tag(OWNER, &list).expect("commitment") == tag);
    let set = SealedSources::new(OWNER, tag, rows).expect("fixture");
    vault.verify(&set).expect("version one");
}
