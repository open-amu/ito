//! Count real slots only inside an isolated process so exhaustion cannot
//! steal a descriptor from an unrelated test or a concurrent caller.

#[cfg(windows)]
#[test]
fn windows_has_no_unix_descriptor_ceiling() {
    assert_eq!(
        ito_network_sys::free_handles(u32::MAX).expect("sample"),
        None
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_limited_child_counts_open_slots_and_leaves_its_soft_limit_alone() {
    use std::{env, fs::File, process::Command};

    use ito_network_sys::free_handles;

    const CHILD: &str = "ITO_TEST_HANDLE_SAMPLE";
    const CASE: &str = "a_limited_child_counts_open_slots_and_leaves_its_soft_limit_alone";
    if env::var(CHILD).as_deref() != Ok(CASE) {
        let limit = r#"current=$(ulimit -S -n) || exit 1
if [ "$current" = unlimited ] || [ "$current" -gt 256 ]; then
    ulimit -S -n 256 || exit 1
fi
exec "$@""#;
        let child = Command::new("/bin/sh")
            .args(["-c", limit, "ito-test"])
            .arg(env::current_exe().expect("test binary"))
            .args(["--exact", CASE, "--nocapture"])
            .env(CHILD, CASE)
            .output()
            .expect("limited child");
        assert!(child.status.success(), "{child:?}");
        assert!(
            String::from_utf8_lossy(&child.stdout)
                .lines()
                .any(|line| line == "verified exhaustion"),
            "missing confirmation {child:?}"
        );
        return;
    }

    let soft_limit = || {
        let sample = Command::new("/bin/sh")
            .args(["-c", "ulimit -S -n"])
            .output()
            .expect("read inherited soft limit");
        assert!(sample.status.success());
        String::from_utf8(sample.stdout)
            .expect("decimal limit")
            .trim()
            .parse::<u32>()
            .expect("finite limit")
    };
    let limit = soft_limit();
    assert!(limit <= 256);
    assert_eq!(free_handles(0).expect("no demand"), Some(0));
    let before = free_handles(u32::MAX).expect("initial sample");
    let mut held = Vec::new();
    loop {
        assert!(held.len() < 256, "missing soft limit");
        match File::open("/dev/null") {
            Ok(file) => held.push(file),
            Err(error) => {
                assert_eq!(error.raw_os_error(), Some(libc::EMFILE));
                break;
            }
        }
    }
    assert_eq!(before, Some(held.len() as u32));
    assert_eq!(free_handles(u32::MAX).expect("exhausted"), Some(0));
    drop(held.swap_remove(0));
    drop(held.pop().expect("another descriptor"));
    assert_eq!(free_handles(1).expect("early return"), Some(1));
    assert_eq!(free_handles(u32::MAX).expect("holes"), Some(2));
    drop(held);
    assert_eq!(free_handles(u32::MAX).expect("released"), before);
    assert_eq!(soft_limit(), limit);
    println!("\nverified exhaustion");
}
