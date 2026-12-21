//! Give linkage checks a real consumer with exactly the production Rust boundary.

fn main() -> Result<(), ito_lt_sys::VersionError> {
    ito_lt_sys::check_abi()
}
