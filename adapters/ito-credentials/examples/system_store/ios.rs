//! Check the stored attributes of all three synthetic slots. The simulator
//! checks the selected protection class, not a physical lock transition.

use security_framework::item::{CloudSync, ItemClass, ItemSearchOptions, Limit};

pub(super) fn retained_and_rotated_slots_require_unlock() {
    // Only the isolated fixture writes to this service on the new simulator.
    let slots = ItemSearchOptions::new()
        .class(ItemClass::generic_password())
        .service("com.github.open-amu.ito.sources.v1")
        .cloud_sync(CloudSync::MatchSyncNo)
        .load_attributes(true)
        .load_data(false)
        .limit(Limit::All)
        .search()
        .expect("local keychain attributes");
    assert_eq!(slots.len(), 3);
    for slot in slots {
        let attributes = slot.simplify_dict().expect("slot attributes");
        // The safe search API exposes the Security framework's strings for
        // kSecAttrAccessible and kSecAttrAccessibleWhenUnlocked.
        assert_eq!(attributes.get("pdmn").map(String::as_str), Some("ak"));
    }
}
