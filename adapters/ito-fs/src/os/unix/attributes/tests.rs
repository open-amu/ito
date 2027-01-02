//! Registration needs a confirmed missing attribute on the current platform.

use ito_ports::store::StoreFailure;
use rustix::io::Errno;

use super::{ABSENT, check_probe, stamp_error};

#[test]
fn failure_to_read_an_attribute_never_proves_a_different_stamp() {
    for error in [ABSENT, Errno::RANGE] {
        assert_eq!(stamp_error(error), StoreFailure::Unauthorized);
    }
    for error in [Errno::ACCESS, Errno::PERM, Errno::IO, Errno::NOTSUP] {
        assert_eq!(stamp_error(error), StoreFailure::Unavailable);
    }
    assert_eq!(stamp_error(Errno::BUSY), StoreFailure::Busy);
}

#[test]
fn only_a_positive_absence_allows_the_root_to_be_registered() {
    assert_eq!(check_probe(Err(ABSENT)), Ok(()));
    assert_eq!(
        check_probe(Err(Errno::NOTSUP)),
        Err(StoreFailure::Unavailable)
    );
    assert_eq!(
        check_probe(Err(Errno::ACCESS)),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(check_probe(Ok(0)), Err(StoreFailure::Unauthorized));
}
