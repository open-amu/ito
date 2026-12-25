//! Registration needs a confirmed missing attribute on the current platform.

use ito_ports::store::StoreFailure;
use rustix::io::Errno;

use super::{ABSENT, check_probe};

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
