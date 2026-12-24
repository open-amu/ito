//! Only payload leaves use this entry. Cargo and the standalone C++ fixtures
//! compile the same synchronous operation without sharing a digest context.
#![cfg(target_os = "linux")]

use sha2_v2::{Digest, Sha256};
use std::panic::catch_unwind;

#[cfg(test)]
#[path = "leaf/tests.rs"]
mod tests;

#[repr(C)]
struct Leaf {
    bytes: [u8; 32],
    ok: u32,
}

const FAILED: Leaf = Leaf {
    bytes: [0; 32],
    ok: 0,
};

// SAFETY: The only declaration is hidden in cpp/disk/leaf.hpp. Each final
// image links either this crate's object or the standalone fixture, never both.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
unsafe extern "C" fn ito_native_v2_leaf(bytes: *const u8, length: u32) -> Leaf {
    if bytes.is_null() || !(1..=16384).contains(&length) {
        return FAILED;
    }
    // SAFETY: The C++ caller holds the initialized block or short tail for the
    // entire call. It does not lend the worker's next, still writable buffer.
    let input = unsafe { std::slice::from_raw_parts(bytes, length as usize) };
    // RustCrypto selects the CPU backend at runtime, including its software
    // fallback. An actual failure cannot authorize a retry with other bytes.
    catch_unwind(|| Leaf {
        bytes: Sha256::digest(input).into(),
        ok: 1,
    })
    .unwrap_or(FAILED)
}
