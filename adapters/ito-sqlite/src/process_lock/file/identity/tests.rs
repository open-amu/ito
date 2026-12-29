//! A snapshot shares the filesystem UUID. Its inode numbers are local
//! to a different tree, even when both file contents match.

use super::*;
use ito_ports::store::{ProfileId, StoreEpoch};

fn history(profile: u64, epoch: u64) -> History {
    History {
        profile: ProfileId::new(profile).expect("profile"),
        epoch: StoreEpoch::new(epoch).expect("epoch"),
    }
}

#[test]
fn each_file_and_the_directory_must_be_on_the_same_device() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let parent = File::open(dir.path())?;
    let number = device(&parent.metadata()?);
    for (database, lock) in [(number ^ 1, number), (number, number ^ 1)] {
        let pair = Pair {
            database: (database, 7),
            lock: (lock, 8),
        };
        assert_eq!(pair.binding(&parent, history(1, 1))?, None);
    }
    Ok(())
}

#[test]
fn the_binding_covers_both_inodes_and_the_exact_volume_subvolume_and_history() {
    let pair = Pair {
        database: (3, 7),
        lock: (3, 8),
    };
    let original = pair.digest(history(1, 1), [5; 16], NonZeroU64::new(6));
    for different in [
        pair.digest(history(1, 1), [5; 16], NonZeroU64::new(7)),
        pair.digest(history(1, 1), [5; 16], None),
        pair.digest(history(1, 1), [6; 16], NonZeroU64::new(6)),
        pair.digest(history(2, 1), [5; 16], NonZeroU64::new(6)),
        pair.digest(history(1, 2), [5; 16], NonZeroU64::new(6)),
        Pair {
            database: (3, 9),
            ..pair
        }
        .digest(history(1, 1), [5; 16], NonZeroU64::new(6)),
        Pair {
            lock: (3, 9),
            ..pair
        }
        .digest(history(1, 1), [5; 16], NonZeroU64::new(6)),
    ] {
        assert_ne!(original, different);
    }
    let mut bytes = Vec::from(1u64.to_be_bytes());
    bytes.extend(1u64.to_be_bytes());
    bytes.extend([5; 16]);
    for n in [6u64, 7, 8] {
        bytes.extend(n.to_be_bytes());
    }
    assert_eq!(original, <[u8; 32]>::from(Sha256::digest(bytes)));
}
