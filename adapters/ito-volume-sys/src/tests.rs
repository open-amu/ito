//! A platform without a volume identity must fail closed.

use super::*;

#[test]
fn an_unavailable_volume_id_cannot_be_registered() {
    assert_eq!(
        VolumeId::new([0; 16], None)
            .expect_err("unknown volume")
            .kind(),
        io::ErrorKind::Unsupported
    );
}
