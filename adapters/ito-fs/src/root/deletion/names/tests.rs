//! The lease and original name can fit even if the longer private slot
//! cannot. Use the DOS budget in UTF-16 units on every test host.

use super::*;

#[test]
fn the_last_unit_of_relative_room_is_usable_but_one_less_refuses_the_member() {
    let token = FileIdentity::new(3).expect("token");
    let name = format!("{:032x}", 8);
    let slot = slot(token, &DeletionMember::Internal { index: 0 });
    let root = format!(r"C:\{}🗂", "a".repeat(171));
    let units = root.encode_utf16().count();
    assert_eq!(units, 176);
    let available = 259 - units - 1;
    assert_eq!(check_slot(available, &name, &slot), Ok(()));
    assert_eq!(
        check_slot(available - 1, &name, &slot),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(
        check_slot(259 - 180 - 1, &name, &slot),
        Err(StoreFailure::Unauthorized)
    );
}
