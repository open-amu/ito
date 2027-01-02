//! A fresh desktop sample may have no default route. Loopback still
//! has a numeric interface owner and needs no external connection.

#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

#[test]
fn repeated_samples_include_the_local_interface_without_a_default_gateway() {
    for _ in 0..3 {
        let current = ito_network_sys::observe().expect("complete interface sample");
        assert!(
            current
                .addresses()
                .iter()
                .any(|entry| { entry.up() && entry.address().is_loopback() && entry.prefix() > 0 })
        );
        assert!(
            current
                .addresses()
                .iter()
                .all(|entry| entry.prefix() <= if entry.address().is_ipv4() { 32 } else { 128 })
        );
    }
}
