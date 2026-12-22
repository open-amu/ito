//! Private process fixture. Its owner can be killed after publication.
//! A second process sees only a synthetic record and tests retention.

#[cfg(any(
    target_os = "linux",
    target_os = "windows",
    all(target_os = "ios", target_abi = "sim")
))]
#[path = "system_store/probe.rs"]
mod probe;

#[cfg(any(
    target_os = "linux",
    target_os = "windows",
    all(target_os = "ios", target_abi = "sim")
))]
fn main() {
    probe::run();
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "windows",
    all(target_os = "ios", target_abi = "sim")
)))]
fn main() {
    panic!("requires an isolated Linux desktop, Windows user or iOS simulator");
}
