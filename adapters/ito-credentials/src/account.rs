//! The durable namespace is shared by all host key stores. Changing a
//! platform must not turn a versioned encryption slot into a replay slot.

use super::KeySlot;
use ito_ports::store::ProfileId;

// Durable namespace. A new envelope version may still require old keys.
pub(super) const SERVICE: &str = "com.github.open-amu.ito.sources.v1";

pub(super) fn account(profile: ProfileId, slot: KeySlot) -> String {
    let id = profile.get();
    match slot {
        KeySlot::Replay => format!("profile/{id}/replay"),
        KeySlot::Encryption(version) => format!("profile/{id}/encryption/{}", version.get()),
    }
}
