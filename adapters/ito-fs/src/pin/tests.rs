//! Exercise transfer limits and failed writes without allocating a giant
//! file or filling a real volume.

use std::{fs::File, time::Instant};

use ito_ports::files::{FileId, FileIdentity, Payload};

use super::{AUDIT_BYTES, Pin, StoreFailure, check_range, identity};

#[test]
fn the_exclusive_end_must_be_representable_and_the_interval_nonempty() {
    let limit = i64::MAX as u64;
    for (offset, length) in [(0, 1), (limit - 1, 1), (limit - 7, 7)] {
        assert_eq!(check_range(offset, length), Ok(()));
    }
    for (offset, length) in [
        (0, 0),
        (limit, 0),
        (limit, 1),
        (limit - 7, 8),
        (limit + 1, 1),
        (u64::MAX, 1),
        (u64::MAX - 2, usize::MAX),
    ] {
        assert_eq!(check_range(offset, length), Err(StoreFailure::OutOfRange));
    }
}

#[test]
fn a_failed_positional_write_discards_the_audit_permit_and_requires_reconciliation() {
    // Exercise the syscall failure path after the ordinary ownership check.
    // A read-only descriptor gives a deterministic failure without disk pressure.
    #[cfg(unix)]
    let file = File::open("/dev/null").expect("read-only descriptor");
    #[cfg(windows)]
    let file = File::open(std::env::current_exe().expect("test executable")).expect("read only");
    let member = FileId::new(9).expect("file");
    let mut pin = Pin {
        charge: None,
        changes: super::Changes::Clean,
        binding: super::Binding::Held(identity(&file).expect("identity")),
        file: Some(crate::os::pin_file(file, member.into())),
        artifact: Payload::new(member, FileIdentity::new(1).expect("token")).artifact,
        member,
        saved: None,
        audit: Some((Instant::now(), AUDIT_BYTES)),
        #[cfg(windows)]
        since_writeback: 0,
    };
    assert_eq!(
        pin.store_at(0, b"sample"),
        Err(StoreFailure::OutcomeUnknown)
    );
    assert!(pin.audit.is_none());
}

thread_local! {
    static LOST_SYNC: std::cell::Cell<bool> = const {std::cell::Cell::new(false)};
    static SYNC: std::cell::Cell<(usize,bool)> = const {std::cell::Cell::new((0,false))};
}

pub(crate) fn observe_sync(full: bool) -> usize {
    SYNC.replace((0, full)).0
}

pub(crate) fn lose_one_sync() {
    observe_sync(false);
    LOST_SYNC.set(true);
}

pub(super) fn before_sync() -> crate::Result<()> {
    let (count, full) = SYNC.get();
    SYNC.set((count + 1, full));
    if LOST_SYNC.replace(false) {
        return Err(crate::os::write_failure(std::io::ErrorKind::Other.into()));
    }
    if full {
        Err(StoreFailure::OutputFull)
    } else {
        Ok(())
    }
}
