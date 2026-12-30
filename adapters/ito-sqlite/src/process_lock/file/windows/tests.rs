//! A serial mismatch or a difference confined to high file ID bits must
//! invalidate an otherwise matching storage history.

use super::*;
use ito_ports::store::{ProfileId, StoreEpoch};

#[test]
fn the_directory_and_both_files_must_match_the_full_volume_and_object_numbers() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let parent = directory(&dir.path().join("tasks.db"))?;
    let volume = handles::identity(&parent)?.0;
    let history = History {
        profile: ProfileId::new(9).expect("profile"),
        epoch: StoreEpoch::new(3).expect("epoch"),
    };
    let pair = Pair {
        database: (volume, 7),
        lock: (volume, 8),
    };
    let original = pair.binding(&parent, history)?.expect("local volume");
    for other in [
        Pair {
            database: (volume ^ (1 << 32), 7),
            ..pair
        },
        Pair {
            lock: (volume ^ (1 << 32), 8),
            ..pair
        },
    ] {
        assert!(other.binding(&parent, history)?.is_none());
    }
    for other in [
        Pair {
            database: (volume, 7 | (1 << 127)),
            ..pair
        },
        Pair {
            lock: (volume, 8 | (1 << 127)),
            ..pair
        },
    ] {
        assert_ne!(other.binding(&parent, history)?, Some(original));
    }
    let mut fields = Vec::new();
    for field in [9, 3, volume, 0, 7, 0, 8] {
        fields.extend(field.to_be_bytes());
    }
    assert_eq!(original, <[u8; 32]>::from(Sha256::digest(fields)));
    Ok(())
}
